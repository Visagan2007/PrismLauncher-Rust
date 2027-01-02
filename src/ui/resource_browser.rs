use crate::ui::localization::{tr, tr_args};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
#[cfg(test)]
use std::io::{Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, bail, ensure};
use eframe::egui::{self, Align, Context, Id, Layout, Margin, Rect, RichText, Ui, Vec2, pos2, vec2};
use tempfile::{TempDir, TempPath};

use super::browser_ui::{IconCache, insert_icon_request};
use super::modpack_browser::{Request, SEARCH_DELAY, spawn_request};
use super::pressed_enter;
use super::widgets;
use super::{
    MessageBoxResult, MessageBoxSpec, MessageBoxState, MessageButton, MessageSegment,
    show_embedded_message_modal_with_enabled,
};
use crate::curseforge::{
    self, CurseForgeClient, FlameFilters, FlameResolvedFile, FlameSearchItem, FlameSort, FlameVersion,
};
use crate::instances::resources::{
    PwTomlDependency, PwTomlMetadata, ResourceEntry, ResourceKind, hash_file_sha512, write_pw_toml,
};
use crate::modrinth::{
    self, ModSideFilter, PackFilters, PackProject, PackSort, PackVersion, modrinth_game_version,
};
use crate::services::meta::MetaClient;
use crate::system::http::{self, DownloadJobOptions, TransferError};
use crate::system::progress::{TaskProgress, TaskStepHandle, truncate_url_human_friendly};

mod dependency_resolution;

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

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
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
            dependencies: v.dependencies.into_iter().map(|dependency| UnifiedDependency {
                project_id: Some(dependency.mod_id.to_string()),
                version_id: None,
                dep_type: dependency.kind().to_owned(),
            }).collect(),
        }
    }

    pub(in crate::ui) fn display_label(&self, installed: bool, selected: bool) -> String {
        let mut text = if self.name.is_empty() {
            self.version_number.clone()
        } else {
            self.name.clone()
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
    pub(in crate::ui) sides: Vec<(Option<String>, Option<String>)>,
    pub(in crate::ui) next_offset: Option<usize>,
    pub(in crate::ui) total: usize,
    pub(in crate::ui) direct_match: bool,
}

#[derive(Clone, Debug)]
pub(in crate::ui) struct UnifiedDetails {
    pub(in crate::ui) title: String,
    pub(in crate::ui) authors: Vec<(String, Option<String>)>,
    pub(in crate::ui) body: String,
    pub(in crate::ui) website_url: Option<String>,
    pub(in crate::ui) issues_url: Option<String>,
    pub(in crate::ui) wiki_url: Option<String>,
    pub(in crate::ui) source_url: Option<String>,
    pub(in crate::ui) discord_url: Option<String>,
    pub(in crate::ui) donations: Vec<(String, String)>,
    pub(in crate::ui) archived: bool,
}

impl UnifiedDetails {
    fn from_modrinth(p: PackProject, project_type: &str) -> Self {
        let slug = p.slug.unwrap_or_else(|| p.id.clone());
        let body = p
            .body
            .filter(|b| !b.trim().is_empty())
            .unwrap_or(p.description);
        let authors = p
            .author
            .filter(|a| !a.trim().is_empty())
            .map(|a| vec![(a.clone(), Some(format!("https://modrinth.com/user/{a}")))])
            .unwrap_or_default();
        let donations = p
            .donation_urls
            .into_iter()
            .filter(|d| !d.url.trim().is_empty() && !d.platform.trim().is_empty())
            .map(|d| (d.platform, d.url))
            .collect();
        let trim_slash = |opt: Option<String>| {
            opt.map(|s| s.trim_end_matches('/').to_owned())
                .filter(|s| !s.is_empty())
        };
        Self {
            title: p.title,
            authors,
            body,
            website_url: Some(format!("https://modrinth.com/{project_type}/{slug}")),
            issues_url: trim_slash(p.issues_url),
            wiki_url: trim_slash(p.wiki_url),
            source_url: trim_slash(p.source_url),
            discord_url: trim_slash(p.discord_url),
            donations,
            archived: p.status.as_deref() == Some("archived"),
        }
    }

    fn from_curseforge(p: FlameSearchItem) -> Self {
        let authors = p
            .authors
            .into_iter()
            .filter(|a| !a.name.trim().is_empty())
            .map(|a| (a.name, a.url.filter(|u| !u.trim().is_empty())))
            .collect();
        let body = p
            .description
            .filter(|b| !b.trim().is_empty())
            .unwrap_or(p.summary);
        let trim_slash = |opt: Option<String>| {
            opt.map(|s| s.trim_end_matches('/').to_owned())
                .filter(|s| !s.is_empty())
        };
        Self {
            title: p.name,
            authors,
            body,
            website_url: p.links.website_url.filter(|s| !s.is_empty()),
            issues_url: trim_slash(p.links.issues_url),
            wiki_url: trim_slash(p.links.wiki_url),
            source_url: trim_slash(p.links.source_url),
            discord_url: None,
            donations: Vec::new(),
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

#[derive(Clone, Debug)]
pub(in crate::ui) struct ReviewItem {
    pub(in crate::ui) download: SelectedDownload,
    pub(in crate::ui) required_by: Vec<String>,
    pub(in crate::ui) maybe_installed: bool,
    pub(in crate::ui) expanded: bool,
}

#[derive(Clone, Debug, Default)]
enum ReviewModalState {
    #[default]
    Closed,
    ResolvingDeps {
        req_id: u64,
        cancel: Arc<AtomicBool>,
    },
    Confirming {
        items: Vec<ReviewItem>,
        warnings: Vec<String>,
        roots_expanded: bool,
    },
}

pub(in crate::ui) enum ResourceBrowserEvent {
    Search(u64, ProviderTab, Result<UnifiedSearchPage>),
    Versions(u64, ProviderTab, String, Result<Vec<UnifiedVersion>>),
    Details(u64, ProviderTab, String, Result<UnifiedDetails>),
    Categories(u64, ProviderTab, Result<Vec<(String, String)>>),
    MinecraftVersions(u64, Result<Vec<(String, bool)>>),
    DependenciesResolved(u64, Vec<ReviewItem>, Vec<String>),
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
    pub(in crate::ui) unavailable_paths: Vec<PathBuf>,
    pub(in crate::ui) skipped_no_metadata: Vec<String>,
    pub(in crate::ui) warnings: Vec<String>,
}

pub(in crate::ui) enum ResourceUpdateCheckEvent {
    Identified(u64, Vec<ResourceEntry>),
    Completed(u64, ResourceUpdateReport),
    Cancelled(u64),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(in crate::ui) struct ResourceBrowserFilters {
    pub(in crate::ui) mc_versions: Vec<String>,
    pub(in crate::ui) mc_version_input: String,
    pub(in crate::ui) loaders: Vec<String>,
    pub(in crate::ui) release_types: Vec<String>,
    pub(in crate::ui) categories: Vec<String>,
    pub(in crate::ui) cf_categories: Vec<String>,
    pub(in crate::ui) side: Option<ModSideFilter>,
    pub(in crate::ui) exclude_disclosures: Vec<String>,
    pub(in crate::ui) open_source: bool,
    pub(in crate::ui) hide_installed: bool,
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
            cf_categories: Vec::new(),
            side: None,
            exclude_disclosures: Vec::new(),
            open_source: false,
            hide_installed: false,
        }
    }

    fn to_modrinth(&self) -> PackFilters {
        PackFilters {
            loaders: self.loaders.clone(),
            minecraft_versions: self.mc_versions.clone(),
            categories: self.categories.clone(),
            release_types: self.release_types.clone(),
            open_source: self.open_source,
            exclude_disclosures: self.exclude_disclosures.clone(),
            side: self.side,
        }
    }

    fn to_curseforge(&self) -> FlameFilters {
        let cats: Vec<u32> = if !self.cf_categories.is_empty() {
            self.cf_categories
                .iter()
                .filter_map(|c| c.parse::<u32>().ok())
                .collect()
        } else {
            self.categories
                .iter()
                .filter_map(|c| c.parse::<u32>().ok())
                .collect()
        };
        FlameFilters {
            loaders: self.loaders.clone(),
            minecraft_version: self.mc_versions.first().cloned(),
            categories: cats,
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
    pub(in crate::ui) slug: String,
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
    version_index: Option<usize>,
}

// Qt keeps one page alive per provider. The search box and download queue are shared.
#[derive(Default)]
struct ProviderPage {
    submitted_query: Option<String>,
    search_deadline: Option<Instant>,
    filters_open: bool,
    filters: ResourceBrowserFilters,
    show_all_mc_versions: bool,
    loaders_expanded: bool,
    search_request: Request<()>,
    projects: Vec<UnifiedProject>,
    project_sides: HashMap<(ProviderTab, String), (Option<String>, Option<String>)>,
    search_offset: usize,
    next_offset: Option<usize>,
    selection: Option<ActiveSelection>,
    pending_toggle: Option<(ProviderTab, String)>,
}

pub(in crate::ui) struct ResourceBrowserModal {
    other_page: ProviderPage,
    pub(in crate::ui) kind: ResourceKind,
    pub(in crate::ui) target_folder: PathBuf,
    pub(in crate::ui) instance_mc_version: String,
    pub(in crate::ui) instance_loaders: Vec<String>,
    pub(in crate::ui) installed_ids: HashSet<String>,
    installed_dependencies: dependency_resolution::InstalledDependencies,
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
    mc_version_catalog: Request<Vec<(String, bool)>>,
    show_all_mc_versions: bool,
    loaders_expanded: bool,
    preferred_channel: UpdateChannel,
    pub(in crate::ui) search_request: Request<()>,
    pub(in crate::ui) projects: Vec<UnifiedProject>,
    project_sides: HashMap<(ProviderTab, String), (Option<String>, Option<String>)>,
    pub(in crate::ui) search_offset: usize,
    pub(in crate::ui) next_offset: Option<usize>,
    selection: Option<ActiveSelection>,
    pending_toggle: Option<(ProviderTab, String)>,
    pub(in crate::ui) icons: IconCache<String, Request<egui::TextureHandle>>,
    pub(in crate::ui) selected_downloads: Vec<SelectedDownload>,
    pub(in crate::ui) changing: Option<ChangingResource>,
    pub(in crate::ui) review_step: bool,
    review_state: ReviewModalState,
    dep_req_id: u64,
    pub(in crate::ui) confirm_close: bool,
    pub(in crate::ui) confirm_close_state: MessageBoxState,
    pub(in crate::ui) downloading: bool,
    pub(in crate::ui) download_request_id: u64,
    pending_progress: Option<Arc<TaskProgress>>,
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
            installed_dependencies: Default::default(),
            active_provider: ProviderTab::Modrinth,
            other_page: ProviderPage { filters: filters.clone(), ..Default::default() },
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
            mc_version_catalog: Request::Idle,
            show_all_mc_versions: false,
            loaders_expanded: false,
            preferred_channel: UpdateChannel::AllReleases,
            search_request: Request::Idle,
            projects: Vec::new(),
            project_sides: HashMap::new(),
            search_offset: 0,
            next_offset: None,
            selection: None,
            pending_toggle: None,
            icons: IconCache::default(),
            selected_downloads: Vec::new(),
            changing: None,
            review_step: false,
            review_state: ReviewModalState::Closed,
            dep_req_id: 0,
            confirm_close: false,
            confirm_close_state: MessageBoxState::default(),
            downloading: false,
            download_request_id: 0,
            pending_progress: None,
        }
    }

    pub(in crate::ui) fn take_pending_progress(&mut self) -> Option<Arc<TaskProgress>> {
        self.pending_progress.take()
    }

    pub(in crate::ui) fn finishes_active_progress(&self, event: &ResourceBrowserEvent) -> bool {
        match event {
            ResourceBrowserEvent::DependenciesResolved(req_id, _, _) => {
                matches!(&self.review_state, ReviewModalState::ResolvingDeps { req_id: active, .. } if *active == *req_id)
            }
            ResourceBrowserEvent::DownloadFinished(id, _) => {
                self.downloading && self.download_request_id == *id
            }
            _ => false,
        }
    }

    pub(in crate::ui) fn with_installed_resources(mut self, entries: &[ResourceEntry]) -> Self {
        self.installed_dependencies.versions = entries.iter()
            .filter_map(|entry| entry.meta.as_ref())
            .filter(|meta| !meta.project_id.is_empty() && matches!(meta.provider.as_str(), "modrinth" | "flame" | "curseforge"))
            .map(|meta| ((ProviderTab::from_str(&meta.provider), meta.project_id.clone()), meta.version_id.clone()))
            .collect();
        self.installed_dependencies.files = entries.iter()
            .map(|entry| dependency_resolution::comparable_filename(&entry.file_name))
            .filter(|name| !name.is_empty()).collect();
        self
    }

    pub(in crate::ui) fn with_disclosure_filter(mut self, filter: &[String]) -> Self {
        self.filters.exclude_disclosures = filter.to_vec();
        self.other_page.filters.exclude_disclosures = filter.to_vec();
        self
    }

    pub(in crate::ui) fn with_update_channel(mut self, channel: UpdateChannel) -> Self {
        self.preferred_channel = channel;
        self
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

    fn singular_name(&self) -> String {
        match self.kind {
            ResourceKind::Mods => "mod".into(),
            ResourceKind::CoreMods => "core mod".into(),
            ResourceKind::NilMods => "nilmod".into(),
            ResourceKind::ResourcePacks => "resource pack".into(),
            ResourceKind::DataPacks => "data pack".into(),
            ResourceKind::TexturePacks => "texture pack".into(),
            ResourceKind::ShaderPacks => "shader pack".into(),
        }
    }

    fn plural_name(&self) -> String {
        tr(&self.kind.display_name().to_lowercase()).into_owned()
    }

    pub(in crate::ui) fn title(&self) -> String {
        if let Some(ch) = &self.changing {
            return tr_args("Change %1 version", &[&ch.name]);
        }
        tr_args("Download %1", &[&self.plural_name()])
    }

    pub(in crate::ui) fn geometry_key(&self) -> String {
        format!("resource-browser-{}", self.kind.id())
    }

    fn switch_provider(&mut self, provider: ProviderTab) {
        use std::mem::swap;
        if self.active_provider == provider {
            return;
        }
        self.active_provider = provider;
        let page = &mut self.other_page;
        swap(&mut self.submitted_query, &mut page.submitted_query);
        swap(&mut self.search_deadline, &mut page.search_deadline);
        swap(&mut self.filters_open, &mut page.filters_open);
        swap(&mut self.filters, &mut page.filters);
        swap(&mut self.show_all_mc_versions, &mut page.show_all_mc_versions);
        swap(&mut self.loaders_expanded, &mut page.loaders_expanded);
        swap(&mut self.search_request, &mut page.search_request);
        swap(&mut self.projects, &mut page.projects);
        swap(&mut self.project_sides, &mut page.project_sides);
        swap(&mut self.search_offset, &mut page.search_offset);
        swap(&mut self.next_offset, &mut page.next_offset);
        swap(&mut self.selection, &mut page.selection);
        swap(&mut self.pending_toggle, &mut page.pending_toggle);
    }

    pub(in crate::ui) fn receive(
        &mut self,
        event: ResourceBrowserEvent,
        ctx: &Context,
        tx: &mpsc::Sender<super::Event>,
    ) -> Option<Result<DownloadReport>> {
        // Finish in-flight searches and version requests on their originating page.
        let origin = match &event {
            ResourceBrowserEvent::Search(_, provider, _)
            | ResourceBrowserEvent::Versions(_, provider, _, _)
            | ResourceBrowserEvent::Details(_, provider, _, _) => *provider,
            _ => self.active_provider,
        };
        let visible = self.active_provider;
        self.switch_provider(origin);
        let result = self.receive_page_event(event, ctx, tx);
        self.switch_provider(visible);
        result
    }

    fn receive_page_event(
        &mut self,
        event: ResourceBrowserEvent,
        ctx: &Context,
        tx: &mpsc::Sender<super::Event>,
    ) -> Option<Result<DownloadReport>> {
        match event {
            ResourceBrowserEvent::Search(id, provider, result) => {
                if provider != self.active_provider
                    || !matches!(self.search_request, Request::Loading(expected) if expected == id)
                {
                    return None;
                }
                let mapped = result.map(|page| {
                    let prev_len = self.projects.len();
                    for (project, side) in page
                        .projects
                        .into_iter()
                        .zip(page.sides.into_iter().chain(std::iter::repeat((None, None))))
                    {
                        self.project_sides
                            .insert((project.provider, project.id.clone()), side);
                        if !self.projects.iter().any(|p| p.id == project.id) {
                            self.projects.push(project);
                        }
                    }
                    self.next_offset = page.next_offset.filter(|&off| {
                        off > self.search_offset
                            && self.projects.len() < page.total
                            && self.projects.len() > prev_len
                    });
                    if page.direct_match && self.projects.len() == 1 {
                        let first = self.projects[0].clone();
                        self.select_project(ctx, tx, first);
                    }
                });
                self.search_request.receive(id, mapped);
                None
            }
            ResourceBrowserEvent::Versions(id, provider, project_id, result) => {
                let mut ready_toggle = false;
                if let Some(sel) = &mut self.selection
                    && sel.project.provider == provider
                    && sel.project.id == project_id
                {
                    sel.versions.receive(id, result);
                    if sel.versions.ready().is_some() {
                        ready_toggle = self
                            .pending_toggle
                            .as_ref()
                            .is_some_and(|(p, pid)| *p == provider && pid == &project_id);
                    }
                }
                self.sync_selection_version_index();
                if ready_toggle {
                    self.pending_toggle = None;
                    self.queue_first_matching_version();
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
            ResourceBrowserEvent::MinecraftVersions(id, result) => {
                self.mc_version_catalog.receive(id, result);
                None
            }
            ResourceBrowserEvent::DependenciesResolved(req_id, items, warnings) => {
                if let ReviewModalState::ResolvingDeps {
                    req_id: active,
                    cancel,
                } = &self.review_state
                    && *active == req_id
                {
                    if cancel.load(Ordering::Relaxed) {
                        self.review_state = ReviewModalState::Closed;
                        self.review_step = false;
                    } else {
                        self.review_state = ReviewModalState::Confirming {
                            items,
                            warnings,
                            roots_expanded: true,
                        };
                        self.review_step = true;
                    }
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

    fn version_matches_filters(&self, ver: &UnifiedVersion) -> bool {
        if self.kind.is_mod_like() && !self.filters.loaders.is_empty() {
            let known: Vec<&str> = ver
                .loaders
                .iter()
                .map(String::as_str)
                .filter(|l| {
                    matches!(
                        l.to_ascii_lowercase().as_str(),
                        "neoforge"
                            | "forge"
                            | "cauldron"
                            | "liteloader"
                            | "fabric"
                            | "quilt"
                            | "babric"
                            | "bta-babric"
                            | "legacy-fabric"
                            | "ornithe"
                            | "rift"
                    )
                })
                .collect();
            if !known.is_empty()
                && !known.iter().any(|l| {
                    self.filters
                        .loaders
                        .iter()
                        .any(|want| want.eq_ignore_ascii_case(l))
                })
            {
                return false;
            }
        }
        if !self.filters.release_types.is_empty()
            && !self
                .filters
                .release_types
                .iter()
                .any(|r| r.eq_ignore_ascii_case(&ver.version_type))
        {
            return false;
        }
        if !self.filters.mc_versions.is_empty() && !ver.game_versions.is_empty() {
            let matches_mc = self.filters.mc_versions.iter().any(|want| {
                let mapped = modrinth_game_version(want);
                ver.game_versions
                    .iter()
                    .any(|gv| gv == want || gv == &mapped)
            });
            if !matches_mc {
                return false;
            }
        }
        true
    }

    fn sync_selection_version_index(&mut self) {
        let queued_ver_id = self.selection.as_ref().and_then(|sel| {
            self.selected_downloads
                .iter()
                .find(|d| d.project.id == sel.project.id && d.provider == sel.project.provider)
                .map(|d| d.version.id.clone())
        });
        let filtered_indices: Vec<usize> = {
            let Some(sel) = &self.selection else {
                return;
            };
            let Some(vs) = sel.versions.ready() else {
                return;
            };
            vs.iter()
                .enumerate()
                .filter(|(_, v)| self.version_matches_filters(v))
                .map(|(idx, _)| idx)
                .collect()
        };
        if filtered_indices.is_empty() {
            if let Some(sel) = &mut self.selection {
                sel.version_index = None;
            }
            return;
        }
        let Some(sel) = &self.selection else {
            return;
        };
        let Some(vs) = sel.versions.ready() else {
            return;
        };
        let chosen = queued_ver_id
            .as_ref()
            .and_then(|qid| filtered_indices.iter().copied().find(|&i| vs[i].id == *qid))
            .or_else(|| sel.version_index.filter(|curr| filtered_indices.contains(curr)))
            .or_else(|| {
                filtered_indices
                    .iter()
                    .copied()
                    .find(|&i| self.preferred_channel.matches(&vs[i].version_type))
                    .or_else(|| filtered_indices.first().copied())
            });
        if let Some(sel) = &mut self.selection {
            sel.version_index = chosen;
        }
    }

    fn toggle_current_selection(&mut self) {
        let Some((proj, ver)) = self
            .current_selected_version()
            .map(|(p, v)| (p.clone(), v.clone()))
        else {
            return;
        };
        if let Some(idx) = self
            .selected_downloads
            .iter()
            .position(|d| d.project.id == proj.id && d.provider == proj.provider)
        {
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
                let pid = project_id;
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
            version_index: None,
        });
    }

    fn start_search(&mut self, ctx: &Context, tx: &mpsc::Sender<super::Event>, offset: usize) {
        if offset == 0 {
            self.projects.clear();
            self.icons.clear();
            self.selection = None;
            self.pending_toggle = None;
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
                        |page| {
                            let mut sides = Vec::with_capacity(page.packs.len());
                            let mut projects = Vec::with_capacity(page.packs.len());
                            for p in page.packs {
                                sides.push((p.client_side.clone(), p.server_side.clone()));
                                projects.push(UnifiedProject::from_modrinth(p, &pt));
                            }
                            UnifiedSearchPage {
                                projects,
                                sides,
                                next_offset: page.next_offset,
                                total: page.total,
                                direct_match: page.direct_match,
                            }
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
                        "CurseForge is unavailable. Check your key under Settings → Services → API Keys."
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
                            sides: vec![(None, None); page.packs.len()],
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
        ctx.request_repaint();
    }

    #[cfg(test)]
    pub(in crate::ui) fn show(
        &mut self,
        ctx: &Context,
        tx: &mpsc::Sender<super::Event>,
        artwork: &mut super::Artwork,
        root: &Path,
        mod_dependencies_disabled: bool,
    ) -> BrowserAction {
        self.show_with_enabled(ctx, tx, artwork, root, mod_dependencies_disabled, true)
    }

    pub(in crate::ui) fn show_with_enabled(
        &mut self,
        ctx: &Context,
        tx: &mpsc::Sender<super::Event>,
        artwork: &mut super::Artwork,
        root: &Path,
        mod_dependencies_disabled: bool,
        enabled: bool,
    ) -> BrowserAction {
        self.show_window(ctx, tx, artwork, root, mod_dependencies_disabled, enabled, false)
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::ui) fn show_window(
        &mut self,
        ctx: &Context,
        tx: &mpsc::Sender<super::Event>,
        artwork: &mut super::Artwork,
        root: &Path,
        mod_dependencies_disabled: bool,
        enabled: bool,
        native: bool,
    ) -> BrowserAction {
        let popup_was_open = ctx.memory(|m| m.any_popup_open());
        let mut action = BrowserAction::KeepOpen;
        let screen = ctx.screen_rect().size();
        let (dlg_w, dlg_h) = if native {
            ((screen.x - 16.0).max(700.0), (screen.y - 12.0).max(430.0))
        } else {
            ((screen.x * 0.88).clamp(760.0, 1080.0), (screen.y * 0.84).clamp(480.0, 740.0))
        };

        let title = self.title();
        let body_enabled = enabled && !self.downloading;
        let content = |ui: &mut Ui| {
            if !body_enabled {
                ui.disable();
            }
            ui.set_width(dlg_w);
            ui.set_height(dlg_h);
            if !native {
                ui.horizontal(|ui| {
                    ui.set_height(22.0);
                    ui.label(RichText::new(&title).size(13.5).strong());
                });
                ui.separator();
            }

            let body_h = if native { dlg_h } else { (dlg_h - 38.0).max(280.0) };
            if self.changing.is_some() {
                ui.allocate_ui_with_layout(
                    vec2(dlg_w, body_h),
                    Layout::top_down(Align::Min),
                    |ui| {
                        action = self.show_change_version_body(ui, ctx, tx, dlg_w, body_h);
                    },
                );
            } else {
                // PageContainer 1:1 grid:
                // Left column: full-height vertical QListView sidebar (Modrinth, CurseForge)
                // Right column: Page title header + stacked ResourcePage + bottom dialog buttons
                ui.allocate_ui_with_layout(
                    vec2(dlg_w, body_h),
                    Layout::left_to_right(Align::Min),
                    |ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        let sidebar_w = 152.0_f32;
                        ui.push_id("res_page_sidebar", |ui| {
                            self.render_page_sidebar(ui, ctx, artwork, sidebar_w, body_h);
                        });

                        let right_w = (dlg_w - sidebar_w - 8.0).max(340.0);
                        ui.allocate_ui_with_layout(
                            vec2(right_w, body_h),
                            Layout::top_down(Align::Min),
                            |ui| {
                                ui.set_width(right_w);
                                ui.set_height(body_h);

                                // PageContainer headerHLayout (bold pointSize + 2)
                                ui.push_id("res_page_header", |ui| {
                                    ui.label(
                                        RichText::new(self.active_provider.label())
                                            .size(15.0)
                                            .strong(),
                                    );
                                    ui.add_space(4.0);
                                });

                                let footer_h = 28.0_f32;
                                let page_h = (ui.available_height() - footer_h - 6.0).max(160.0);
                                ui.push_id("res_page_body", |ui| {
                                    self.show_browser_pane(
                                        ui,
                                        ctx,
                                        tx,
                                        artwork,
                                        right_w,
                                        page_h,
                                    );
                                });

                                ui.add_space(2.0);
                                ui.push_id("res_dialog_footer", |ui| {
                                    self.render_dialog_footer(
                                        ui,
                                        ctx,
                                        tx,
                                        artwork,
                                        right_w,
                                        footer_h,
                                        mod_dependencies_disabled,
                                        &mut action,
                                    );
                                });
                            },
                        );
                    },
                );
            }
        };
        let modal = if native {
            egui::CentralPanel::default()
                .frame(egui::Frame::central_panel(&ctx.style()).inner_margin(Margin::symmetric(8, 6)))
                .show(ctx, content);
            None
        } else {
            let modal_id = Id::new("resource_download_modal");
            let modal_area = egui::Modal::default_area(modal_id)
                .constrain(true)
                .default_size(vec2(dlg_w, dlg_h))
                .interactable(body_enabled);
            Some(widgets::show_modal_with_enabled(
                ctx, modal_id, modal_area, None, None, body_enabled, content,
            ))
        };

        let has_overlay = !matches!(self.review_state, ReviewModalState::Closed);
        match self.review_state.clone() {
            ReviewModalState::Closed | ReviewModalState::ResolvingDeps { .. } => {}
            ReviewModalState::Confirming { .. } => {
                self.show_review_modal(ctx, tx, enabled);
            }
        }

        if self.confirm_close {
            let spec = MessageBoxSpec::question(
                "resource_download_confirm_close",
                "Confirmation Needed",
                super::localization::tr_plural(
                    "You have %n selected resources.\nAre you sure you want to close this dialog?",
                    self.selected_downloads.len() as u64,
                ),
            )
            .with_buttons([MessageButton::yes(), MessageButton::no()])
            .with_default("no");
            match show_embedded_message_modal_with_enabled(
                ctx,
                artwork,
                root,
                &spec,
                &mut self.confirm_close_state,
                enabled,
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
        } else if enabled && !has_overlay && !self.downloading && !popup_was_open {
            let close_requested = if let Some(ref modal) = modal {
                widgets::dialog_escape(ctx, modal)
            } else {
                ctx.input(|input| input.viewport().close_requested())
                    || (!ctx.memory(|memory| memory.any_popup_open() || memory.top_modal_layer().is_some())
                        && ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape)))
            };
            if close_requested {
                if self.selected_downloads.is_empty() {
                    return BrowserAction::Close;
                }
                self.confirm_close = true;
                self.confirm_close_state = MessageBoxState::default();
            }
        }

        action
    }

    fn render_page_sidebar(
        &mut self,
        ui: &mut Ui,
        ctx: &Context,
        artwork: &super::Artwork,
        sidebar_w: f32,
        body_h: f32,
    ) {
        let (base_bg, _) = super::Launcher::prism_base_colors(ui.visuals());
        let (hi_bg, hi_fg) = super::Launcher::prism_highlight_colors(ui.visuals());
        let border = ui.visuals().widgets.noninteractive.bg_stroke;
        egui::Frame::new()
            .fill(base_bg)
            .stroke(border)
            .corner_radius(0.0)
            .inner_margin(Margin::same(1))
            .show(ui, |ui| {
                // CRITICAL: ui.vertical prevents inherited horizontal layout from stacking tabs side-by-side
                let inner_sidebar_w = (sidebar_w - 4.0).max(100.0);
                ui.vertical(|ui| {
                    ui.set_width(inner_sidebar_w);
                    ui.set_min_height((body_h - 4.0).max(200.0));
                    ui.spacing_mut().item_spacing = Vec2::ZERO;
                    for provider in ProviderTab::ALL {
                        let selected = self.active_provider == provider;
                        let (rect, resp) = ui.allocate_exact_size(
                            vec2(inner_sidebar_w, 40.0),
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
                        let icon_rect = Rect::from_min_size(
                            pos2(rect.left() + 10.0, rect.center().y - 12.0),
                            Vec2::splat(24.0),
                        );
                        if let Some(tex) = artwork.glyphs.get(provider.icon_key()) {
                            egui::Image::new(tex).paint_at(ui, icon_rect);
                        }
                        let fg = if selected {
                            hi_fg
                        } else {
                            ui.visuals().text_color()
                        };
                        ui.painter().text(
                            pos2(icon_rect.max.x + 8.0, rect.center().y),
                            egui::Align2::LEFT_CENTER,
                            provider.label(),
                            egui::FontId::proportional(13.0),
                            fg,
                        );
                        if resp.clicked() && self.active_provider != provider {
                            self.switch_provider(provider);
                            ctx.request_repaint();
                        }
                    }
                });
            });
    }

    #[allow(clippy::too_many_arguments)]
    fn render_dialog_footer(
        &mut self,
        ui: &mut Ui,
        ctx: &Context,
        tx: &mpsc::Sender<super::Event>,
        artwork: &super::Artwork,
        width: f32,
        footer_h: f32,
        mod_dependencies_disabled: bool,
        action: &mut BrowserAction,
    ) {
        ui.allocate_ui_with_layout(vec2(width, footer_h), Layout::left_to_right(Align::Center), |ui| {
            let help_clicked = if let Some(help_tex) = artwork.glyphs.get("help") {
                ui.add(egui::Button::image_and_text(
                    (help_tex.id(), vec2(14.0, 14.0)),
                    "Help",
                ))
                .clicked()
            } else {
                ui.button(tr("Help")).clicked()
            };
            if help_clicked {
                let slug = match self.kind {
                    ResourceKind::Mods | ResourceKind::CoreMods | ResourceKind::NilMods => "Mod-platform",
                    ResourceKind::ResourcePacks | ResourceKind::TexturePacks => "Download-resource-packs",
                    ResourceKind::DataPacks => "Download-data-packs",
                    ResourceKind::ShaderPacks => "Download-shader-packs",
                };
                ctx.open_url(egui::OpenUrl::new_tab(format!(
                    "https://prismlauncher.org/wiki/help-pages/{slug}/"
                )));
            }

            let count = self.selected_downloads.len();
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button(tr("Cancel")).clicked() {
                    if self.selected_downloads.is_empty() {
                        *action = BrowserAction::Close;
                    } else {
                        self.confirm_close = true;
                        self.confirm_close_state = MessageBoxState::default();
                    }
                }
                let review_resp = ui
                    .add_enabled(count > 0 && !self.downloading, egui::Button::new(tr("Review and confirm")))
                    .on_hover_text(
                        tr("Opens a new popup to review your selected resources and confirm your selection. Shortcut: Ctrl+Return"),
                    );
                let ctrl_enter = ui.is_enabled()
                    && count > 0
                    && !self.downloading
                    && !self.confirm_close
                    && matches!(self.review_state, ReviewModalState::Closed)
                    && ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::Enter));
                if review_resp.clicked() || ctrl_enter {
                    self.begin_review(ctx, tx, mod_dependencies_disabled);
                }
            });
        });
    }

    fn begin_review(
        &mut self,
        ctx: &Context,
        tx: &mpsc::Sender<super::Event>,
        mod_dependencies_disabled: bool,
    ) {
        let base_items = self.selected_downloads.clone();
        let has_unresolved_deps = !mod_dependencies_disabled
            && self.kind.is_mod_like()
            && base_items.iter().any(|item| {
                item.version.dependencies.iter().any(|d| {
                        d.dep_type == "required"
                    })
            });

        if !has_unresolved_deps {
            let items = build_review_items(&base_items, Vec::new());
            self.review_state = ReviewModalState::Confirming {
                items,
                warnings: Vec::new(),
                roots_expanded: true,
            };
            self.review_step = true;
            return;
        }

        let req_id = self.dep_req_id.wrapping_add(1);
        self.dep_req_id = req_id;
        let wake_ctx = ctx.clone();
        let progress = TaskProgress::new("Please wait...", Arc::new(move || wake_ctx.request_repaint()));
        progress.set_status("Searching for dependencies...");
        progress.set_abortable(true, true);
        let cancel = progress.cancelled_arc();
        self.pending_progress = Some(Arc::clone(&progress));
        self.review_state = ReviewModalState::ResolvingDeps {
            req_id,
            cancel: Arc::clone(&cancel),
        };
        spawn_resolve_review_dependencies(
            ctx,
            tx,
            req_id,
            base_items,
            self.instance_mc_version.clone(),
            self.instance_loaders.clone(),
            self.installed_ids.clone(),
            self.installed_dependencies.clone(),
            self.flame_client.clone(),
            cancel,
            Some(progress),
        );
    }

    fn show_browser_pane(
        &mut self,
        ui: &mut Ui,
        ctx: &Context,
        tx: &mpsc::Sender<super::Event>,
        artwork: &super::Artwork,
        pane_w: f32,
        pane_h: f32,
    ) {
        let supports_filtering = self.kind.is_mod_like();
        if !supports_filtering {
            self.filters_open = false;
        }

        let old_filters = self.filters.clone();
        let old_mr_sort = self.mr_sort;
        let old_cf_sort = self.cf_sort;
        let mut submit_query = false;
        let mut search_has_focus = false;

        let pane_top_y = ui.cursor().min.y;
        let search_hint = format!("Search for {}...", self.plural_name());
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            let filter_btn_w = if supports_filtering { 94.0 } else { 0.0 };
            if supports_filtering {
                let btn = egui::Button::new(tr("Filter options")).selected(self.filters_open);
                if ui.add_sized([filter_btn_w, 22.0], btn).clicked() {
                    self.filters_open = !self.filters_open;
                }
            }
            let search_w = if supports_filtering {
                (pane_w - filter_btn_w - 6.0).max(80.0)
            } else {
                pane_w.max(80.0)
            };
            let resp = super::browser_ui::search_input(
                ui,
                &mut self.search_query,
                search_w,
                &search_hint,
            );
            search_has_focus = resp.has_focus();
            submit_query = ui.is_enabled() && pressed_enter(ui, &resp);
        });

        ui.add_space(4.0);

        let filters_visible = supports_filtering && self.filters_open;
        let used_top = (ui.cursor().min.y - pane_top_y).max(0.0);
        let split_h = (pane_h - used_top - 58.0).max(120.0);
        let filter_w = if filters_visible {
            (pane_w * 0.29).clamp(205.0, 270.0)
        } else {
            0.0
        };
        let rem_w = (pane_w - if filters_visible { filter_w + 6.0 } else { 0.0 }).max(180.0);
        let list_w = (rem_w * 0.48).max(140.0);
        let desc_w = (rem_w - list_w - 6.0).max(120.0);

        let mut picked_project: Option<UnifiedProject> = None;
        let mut toggled_project: Option<UnifiedProject> = None;
        let mut fetch_next = false;
        let mut visible_icons: Vec<String> = Vec::new();
        let query_changed = self.submitted_query.as_deref() != Some(self.search_query.as_str());
        let mut filtered_projects = Vec::new();

        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            if filters_visible {
                super::browser_ui::single_pane_frame(
                    ui,
                    "res_browser_filters",
                    filter_w,
                    split_h,
                    Margin::same(4),
                    |ui| {
                        self.render_filter_panel(ui);
                    },
                );
            }

            let placeholder_tex = artwork.glyphs.get("screenshot-placeholder");
            super::browser_ui::single_pane_frame(
                ui,
                "res_browser_list",
                list_w,
                split_h,
                Margin::same(1),
                |ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    if !query_changed {
                        filtered_projects.extend(
                            self.projects.iter().enumerate().filter_map(|(index, project)| {
                                self.project_passes_local_filters(project).then_some(index)
                            }),
                        );
                        super::browser_ui::show_project_rows(ui, filtered_projects.len(), |ui, rows| {
                            for row_idx in rows {
                                let proj = &self.projects[filtered_projects[row_idx]];
                                let selected = self
                                    .selection
                                    .as_ref()
                                    .is_some_and(|s| s.project.id == proj.id);
                                let queued = self
                                    .selected_downloads
                                    .iter()
                                    .any(|d| d.project.id == proj.id && d.provider == proj.provider);
                                let installed = self.is_project_installed(proj);
                                let icon = proj
                                    .icon_url
                                    .as_ref()
                                    .and_then(|url| self.icons.get(url))
                                    .and_then(Request::ready);
                                let item_resp = ui
                                    .push_id((proj.provider as u8, &proj.id), |ui| {
                                        super::ProjectItem::new(
                                            &proj.title,
                                            &proj.description,
                                            icon,
                                            vec2(40.0, 40.0),
                                            selected,
                                        )
                                        .with_placeholder(placeholder_tex)
                                        .with_checkbox(queued)
                                        .with_installed(installed)
                                        .with_multiline_description(true)
                                        .with_sharp_selection(true)
                                        .with_alternate_row(row_idx % 2 == 1)
                                        .show_interactive(ui)
                                    })
                                    .inner;
                                if item_resp.checkbox_clicked
                                    || item_resp.row.double_clicked()
                                    || item_resp.row.middle_clicked()
                                {
                                    toggled_project = Some(proj.clone());
                                } else if item_resp.row.clicked() && !selected {
                                    picked_project = Some(proj.clone());
                                }
                                if ui.is_rect_visible(item_resp.row.rect)
                                    && let Some(url) = &proj.icon_url
                                    && !self.icons.contains_key(url)
                                {
                                    visible_icons.push(url.clone());
                                }
                            }
                        });
                    }

                    match &self.search_request {
                        Request::Failed(err) => {
                            ui.colored_label(ui.visuals().error_fg_color, err);
                            if ui.button(tr("Retry")).clicked() {
                                fetch_next = true;
                            }
                        }
                        Request::Ready(()) if self.projects.is_empty() => {
                            ui.label(tr("No matching resources found."));
                        }
                        Request::Ready(()) if !query_changed && self.next_offset.is_some() => {
                            fetch_next = super::browser_ui::end_of_results_visible(ui);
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

        // Keyboard navigation in pack list when search box does not have focus
        if ui.is_enabled()
            && !search_has_focus
            && matches!(self.review_state, ReviewModalState::Closed)
            && !self.confirm_close
            && !filtered_projects.is_empty()
        {
            let cur_idx = self
                .selection
                .as_ref()
                .and_then(|s| filtered_projects.iter().position(|&index| {
                    self.projects[index].id == s.project.id
                }));
            if ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown)) {
                let next = cur_idx.map_or(0, |idx| (idx + 1).min(filtered_projects.len() - 1));
                picked_project = Some(self.projects[filtered_projects[next]].clone());
            } else if ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp)) {
                let prev = cur_idx.map_or(0, |idx| idx.saturating_sub(1));
                picked_project = Some(self.projects[filtered_projects[prev]].clone());
            } else if ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter))
                && let Some(sel) = &self.selection
            {
                toggled_project = Some(sel.project.clone());
            }
        }

        // Bottom ResourcePage gridLayout_4:
        // Row 0: [sortByBox]  ...  "Version selected:" [versionSelectionBox]
        // Row 1: [search status]                      [resourceSelectionButton (matching width)]
        ui.add_space(4.0);
        let sort_w = 175.0_f32;
        let label_w = 104.0_f32;
        let combo_w = (pane_w - sort_w - label_w - 14.0).clamp(150.0, 208.0);
        ui.push_id("res_bottom_controls", |ui| {
            ui.allocate_ui_with_layout(vec2(pane_w, 50.0), Layout::top_down(Align::Min), |ui| {
                ui.horizontal(|ui| {
                    ui.set_height(22.0);
                    match self.active_provider {
                        ProviderTab::Modrinth => {
                            egui::ComboBox::from_id_salt("res_mr_sort")
                                .selected_text(tr(resource_sort_label(self.mr_sort.label())))
                                .width(sort_w)
                                .truncate()
                                .icon(super::browser_ui::combo_chevron_icon)
                                .show_ui(ui, |ui| {
                                    for sort in PackSort::ALL {
                                        ui.selectable_value(&mut self.mr_sort, sort, tr(resource_sort_label(sort.label())));
                                    }
                                });
                        }
                        ProviderTab::CurseForge => {
                            egui::ComboBox::from_id_salt("res_cf_sort")
                                .selected_text(tr(resource_sort_label(self.cf_sort.label())))
                                .width(sort_w)
                                .truncate()
                                .icon(super::browser_ui::combo_chevron_icon)
                                .show_ui(ui, |ui| {
                                    for sort in FlameSort::ALL {
                                        ui.selectable_value(&mut self.cf_sort, sort, tr(resource_sort_label(sort.label())));
                                    }
                                });
                        }
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        self.render_constrained_version_combo(ui, combo_w);
                        ui.label(tr("Version selected:"));
                    });
                });

                ui.add_space(3.0);
                ui.horizontal(|ui| {
                    ui.set_height(22.0);
                    if matches!(self.search_request, Request::Loading(_)) {
                        let status = if self.search_offset == 0 {
                            format!("Searching {}…", self.active_provider.label())
                        } else {
                            "Loading more results…".to_owned()
                        };
                        ui.allocate_ui_with_layout(
                            vec2(sort_w, 22.0),
                            Layout::left_to_right(Align::Center),
                            |ui| {
                                ui.set_max_width(sort_w);
                                ui.spacing_mut().item_spacing.x = 6.0;
                                ui.add(egui::Spinner::new().size(15.0));
                                ui.add(egui::Label::new(status).truncate());
                            },
                        );
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        self.render_selection_action_button(ui, combo_w);
                    });
                });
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

        if filters_visible {
            match self.active_provider {
                ProviderTab::Modrinth if matches!(self.mr_categories, Request::Idle) => {
                    let pt = self.kind.modrinth_project_type().to_owned();
                    self.mr_categories = spawn_request(ctx, tx, move |id| {
                        let cats = modrinth::resource_categories(&pt)
                            .map(|cs| cs.into_iter().map(|c| (c.clone(), format_category_label(&c))).collect());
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
            self.load_mc_version_catalog(ctx, tx);
        }

        self.apply_local_filter_change(&old_filters);

        let initial = self.submitted_query.is_none();
        if query_changed
            || old_filters.needs_remote_requery(&self.filters)
            || old_mr_sort != self.mr_sort
            || old_cf_sort != self.cf_sort
        {
            self.submitted_query = Some(self.search_query.clone());
            self.projects.clear();
            self.project_sides.clear();
            self.icons.clear();
            self.selection = None;
            self.pending_toggle = None;
            self.next_offset = None;
            self.search_request = Request::Idle;
            self.search_deadline = Some(
                Instant::now()
                    + if initial
                        || old_filters.needs_remote_requery(&self.filters)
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
        } else if let Some(proj) = toggled_project {
            self.handle_project_toggle(ctx, tx, proj);
        } else if let Some(proj) = picked_project {
            self.select_project(ctx, tx, proj);
        }
    }

    fn is_project_installed(&self, proj: &UnifiedProject) -> bool {
        self.installed_ids.contains(&proj.id) || self.installed_ids.contains(&proj.slug)
    }

    fn apply_local_filter_change(&mut self, old: &ResourceBrowserFilters) {
        if old.release_types != self.filters.release_types {
            // The version response was constrained by the previous release filters.
            // Re-selecting the same row must start a fresh request, even after no matches.
            self.selection = None;
            self.pending_toggle = None;
        } else if old != &self.filters {
            self.sync_selection_version_index();
        }
    }

    fn project_passes_local_filters(&self, proj: &UnifiedProject) -> bool {
        if self.filters.hide_installed && self.is_project_installed(proj) {
            return false;
        }
        if proj.provider == ProviderTab::Modrinth
            && let Some(side_filter) = self.filters.side
            && let Some((client_side, server_side)) =
                self.project_sides.get(&(proj.provider, proj.id.clone()))
        {
            let client_ok = matches!(client_side.as_deref(), Some("required" | "optional"));
            let server_ok = matches!(server_side.as_deref(), Some("required" | "optional"));
            let matches_side = match side_filter {
                ModSideFilter::ClientSide => client_ok || (!client_ok && !server_ok),
                ModSideFilter::ServerSide => server_ok || (!client_ok && !server_ok),
                ModSideFilter::UniversalSide => true,
            };
            if !matches_side {
                return false;
            }
        }
        true
    }

    // Row checkboxes choose the first compatible build. The side button uses the combo.
    fn queue_first_matching_version(&mut self) {
        let Some(selection) = &self.selection else { return };
        let Some(versions) = selection.versions.ready() else { return };
        let Some(index) = versions.iter().position(|v| self.version_matches_filters(v)) else { return };
        if let Some(selection) = &mut self.selection {
            selection.version_index = Some(index);
        }
        self.toggle_current_selection();
    }

    fn handle_project_toggle(
        &mut self,
        ctx: &Context,
        tx: &mpsc::Sender<super::Event>,
        proj: UnifiedProject,
    ) {
        if let Some(idx) = self
            .selected_downloads
            .iter()
            .position(|d| d.project.id == proj.id && d.provider == proj.provider)
        {
            self.selected_downloads.remove(idx);
            self.pending_toggle = None;
            if self.selection.as_ref().is_none_or(|s| s.project.id != proj.id) {
                self.select_project(ctx, tx, proj);
            }
            return;
        }
        let already_selected_with_versions = self.selection.as_ref().is_some_and(|s| {
            s.project.id == proj.id && s.project.provider == proj.provider && s.versions.ready().is_some()
        });
        if already_selected_with_versions {
            self.queue_first_matching_version();
        } else {
            self.pending_toggle = Some((proj.provider, proj.id.clone()));
            if self.selection.as_ref().is_none_or(|s| s.project.id != proj.id) {
                self.select_project(ctx, tx, proj);
            }
        }
    }

    fn render_selection_action_button(&mut self, ui: &mut Ui, btn_w: f32) {
        let singular = self.singular_name();
        let state = match &self.selection {
            None => SelectionButtonState::Disabled(format!("Select {singular} for download")),
            Some(sel) => match &sel.versions {
                Request::Idle | Request::Loading(_) => {
                    SelectionButtonState::Disabled("Loading versions...".into())
                }
                Request::Failed(_) => {
                    SelectionButtonState::Disabled("Cannot select invalid version :(".into())
                }
                Request::Ready(_) => {
                    if let Some((proj, ver)) = self.current_selected_version() {
                        let existing_idx = self
                            .selected_downloads
                            .iter()
                            .position(|d| d.project.id == proj.id && d.provider == proj.provider);
                        let label = if existing_idx.is_some() {
                            format!("Deselect {singular} for download")
                        } else {
                            format!("Select {singular} for download")
                        };
                        SelectionButtonState::Ready {
                            label,
                            proj,
                            ver,
                            existing_idx,
                        }
                    } else {
                        SelectionButtonState::Disabled("Cannot select invalid version :(".into())
                    }
                }
            },
        };
        match state {
            SelectionButtonState::Disabled(label) => {
                ui.add_enabled_ui(false, |ui| {
                    ui.add_sized([btn_w, 22.0], egui::Button::new(label).truncate());
                });
            }
            SelectionButtonState::Ready {
                label,
                proj,
                ver,
                existing_idx,
            } => {
                if ui
                    .add_sized([btn_w, 22.0], egui::Button::new(label).truncate())
                    .clicked()
                {
                    if let Some(idx) = existing_idx {
                        self.selected_downloads.remove(idx);
                    } else {
                        let download = SelectedDownload {
                            provider: proj.provider,
                            project: proj.clone(),
                            version: ver.clone(),
                            target_folder: self.target_folder.clone(),
                            kind: self.kind,
                            enabled: true,
                        };
                        self.selected_downloads.push(download);
                    }
                }
            }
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
        let has_manual_download = self.current_selected_version().is_some_and(|(_, version)| {
            version.download_url.is_none()
                && super::browser_ui::safe_http_url(version.browser_download_url.as_deref()).is_some()
        });
        let footer_height = if has_manual_download { 62.0 } else { 40.0 };
        let button = egui::Button::new(tr("Filter options")).selected(self.filters_open);
        if ui.add_sized([94.0, 22.0], button).clicked() {
            self.filters_open = !self.filters_open;
        }
        let pane_h = (body_h - footer_height - 22.0 - ui.spacing().item_spacing.y).max(160.0);
        ui.horizontal_top(|ui| {
            let mut details_width = dlg_w;
            if self.filters_open {
                self.load_mc_version_catalog(ctx, tx);
                let previous = self.filters.clone();
                let filter_width = 198.0;
                details_width -= filter_width + ui.spacing().item_spacing.x;
                super::browser_ui::single_pane_frame(
                    ui, "res_change_version_filters", filter_width, pane_h, Margin::same(6),
                    |ui| self.render_version_filters(ui),
                );
                // Both providers can constrain the returned files on the server.
                if previous != self.filters && let Some(selection) = &self.selection {
                    self.select_project(ctx, tx, selection.project.clone());
                }
            }
            super::browser_ui::single_pane_frame(
                ui, "res_change_version_details", details_width, pane_h, Margin::same(6),
                |ui| self.render_details_pane(ui),
            );
        });
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.label(tr("Version selected:"));
            let combo_w = (dlg_w - 310.0).clamp(150.0, 208.0);
            self.render_constrained_version_combo(ui, combo_w);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button(tr("Cancel")).clicked() {
                    action = BrowserAction::Close;
                }
                if let Some((_, ver)) = self.current_selected_version() {
                    let ver = ver.clone();
                    let can_download = ver.download_url.is_some();
                    let button = ui
                        .add_enabled(can_download, egui::Button::new(tr("Reinstall")))
                        .on_hover_text(tr("Shortcut: Ctrl+Return"))
                        .on_disabled_hover_text(
                            tr("This resource version disallows third-party downloads."),
                        );
                    let shortcut = button.enabled()
                        && !self.downloading
                        && ui.input_mut(|input| {
                            input.consume_key(egui::Modifiers::COMMAND, egui::Key::Enter)
                        });
                    if matches!(action, BrowserAction::KeepOpen)
                        && !self.downloading
                        && (button.clicked() || shortcut)
                    {
                        let req_id = self.download_request_id.wrapping_add(1);
                        self.download_request_id = req_id;
                        self.downloading = true;
                        let wake_ctx = ctx.clone();
                        let progress = TaskProgress::new(
                            "Please wait...",
                            Arc::new(move || wake_ctx.request_repaint()),
                        );
                        progress.set_abortable(true, true);
                        self.pending_progress = Some(Arc::clone(&progress));
                        let target_folder = self.target_folder.clone();
                        let kind = self.kind;
                        let flame_client = self.flame_client.clone();
                        spawn_replace_single_resource_with_progress(
                            ctx,
                            tx,
                            req_id,
                            target_folder,
                            kind,
                            ch.old_path,
                            ch.enabled,
                            ch.provider,
                            ch.name,
                            ch.slug,
                            ver,
                            flame_client,
                            Some(progress),
                        );
                    }
                } else {
                    ui.add_enabled(false, egui::Button::new(tr("Reinstall")));
                }
            });
        });
        if let Some((_, version)) = self.current_selected_version()
            && version.download_url.is_none()
            && let Some(url) = super::browser_ui::safe_http_url(version.browser_download_url.as_deref())
        {
            ui.hyperlink_to(tr("Open manual download page"), url);
        }
        action
    }

    fn load_mc_version_catalog(&mut self, ctx: &Context, tx: &mpsc::Sender<super::Event>) {
        if matches!(self.mc_version_catalog, Request::Idle) {
            self.mc_version_catalog = spawn_request(ctx, tx, move |id| {
                let res = MetaClient::default().fetch_index("net.minecraft").map(|index| {
                    index
                        .versions
                        .into_iter()
                        .map(|v| (v.version, v.kind == "release"))
                        .collect()
                });
                super::Event::ResourceBrowser(ResourceBrowserEvent::MinecraftVersions(id, res))
            });
        }
    }

    fn render_version_filters(&mut self, ui: &mut Ui) {
        let is_mr = self.active_provider == ProviderTab::Modrinth;
        super::widgets::settings_group_box(ui, "Loaders", |ui| {
            for (label, key) in [
                ("NeoForge", "neoforge"),
                ("Forge", "forge"),
                ("Fabric", "fabric"),
                ("Quilt", "quilt"),
            ] {
                toggle_prism_filter(ui, &mut self.filters.loaders, label, key);
            }
            if is_mr {
                if !self.loaders_expanded {
                    if ui
                        .add_sized([ui.available_width(), 22.0], egui::Button::new(tr("Show More")))
                        .clicked()
                    {
                        self.loaders_expanded = true;
                    }
                } else {
                    for (label, key) in [
                        ("LiteLoader", "liteloader"),
                        ("Babric", "babric"),
                        ("BTA (Babric)", "bta-babric"),
                        ("Legacy Fabric", "legacy-fabric"),
                        ("Ornithe", "ornithe"),
                        ("Rift", "rift"),
                    ] {
                        toggle_prism_filter(ui, &mut self.filters.loaders, label, key);
                    }
                }
            }
        });

        ui.add_space(4.0);

        super::widgets::settings_group_box(ui, "Versions", |ui| {
            let mut version_choices: Vec<String> = match &self.mc_version_catalog {
                Request::Ready(list) => list
                    .iter()
                    .filter(|(_, is_rel)| self.show_all_mc_versions || !is_mr || *is_rel)
                    .map(|(v, _)| v.clone())
                    .collect(),
                _ => Vec::new(),
            };
            if !self.instance_mc_version.is_empty()
                && !version_choices.iter().any(|v| v == &self.instance_mc_version)
            {
                version_choices.insert(0, self.instance_mc_version.clone());
            }

            if is_mr {
                super::widgets::prism_checkbox(
                    ui,
                    &mut self.show_all_mc_versions,
                    "Show all versions",
                );
                let combo_label = if self.filters.mc_versions.is_empty() {
                    "All Versions".to_owned()
                } else {
                    self.filters.mc_versions.join(", ")
                };
                egui::ComboBox::from_id_salt("mod_filter_mr_versions")
                    .selected_text(combo_label)
                    .width(ui.available_width())
                    .truncate()
                    .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                    .icon(super::browser_ui::combo_chevron_icon)
                    .show_ui(ui, |ui| {
                        egui::ScrollArea::vertical().max_height(240.0).show(ui, |ui| {
                            if version_choices.is_empty() {
                                ui.label(tr("Loading versions…"));
                            } else {
                                for ver in &version_choices {
                                    let mut checked =
                                        self.filters.mc_versions.iter().any(|v| v == ver);
                                    if super::widgets::prism_checkbox(ui, &mut checked, ver).changed()
                                    {
                                        if checked {
                                            if !self.filters.mc_versions.contains(ver) {
                                                self.filters.mc_versions.push(ver.clone());
                                            }
                                        } else {
                                            self.filters.mc_versions.retain(|v| v != ver);
                                        }
                                        self.filters.mc_version_input =
                                            self.filters.mc_versions.join(" ");
                                    }
                                }
                            }
                        });
                    });
            } else {
                let current = self
                    .filters
                    .mc_versions
                    .first()
                    .cloned()
                    .unwrap_or_else(|| "All Versions".to_owned());
                egui::ComboBox::from_id_salt("mod_filter_cf_version")
                    .selected_text(current)
                    .width(ui.available_width())
                    .truncate()
                    .icon(super::browser_ui::combo_chevron_icon)
                    .show_ui(ui, |ui| {
                        egui::ScrollArea::vertical().max_height(240.0).show(ui, |ui| {
                            if ui
                                .selectable_label(self.filters.mc_versions.is_empty(), tr("All Versions"))
                                .clicked()
                            {
                                self.filters.mc_versions.clear();
                                self.filters.mc_version_input.clear();
                            }
                            for ver in &version_choices {
                                let is_cur =
                                    self.filters.mc_versions.first().is_some_and(|v| v == ver);
                                if ui.selectable_label(is_cur, ver).clicked() {
                                    self.filters.mc_versions = vec![ver.clone()];
                                    self.filters.mc_version_input = ver.clone();
                                }
                            }
                        });
                    });
            }
        });

        ui.add_space(4.0);

        if self.changing.is_some() {
            self.render_release_types(ui);
        }
    }

    fn render_release_types(&mut self, ui: &mut Ui) {
        super::widgets::settings_group_box(ui, "Release type", |ui| {
            for (label, key) in [
                ("Release", "Release"),
                ("Beta", "Beta"),
                ("Alpha", "Alpha"),
                ("Unknown", "Unknown"),
            ] {
                toggle_prism_filter(ui, &mut self.filters.release_types, label, key);
            }
        });
    }

    fn render_filter_panel(&mut self, ui: &mut Ui) {
        let is_mr = self.active_provider == ProviderTab::Modrinth;

        // 1. Categories
        super::widgets::settings_group_box(ui, "Categories", |ui| {
            let cat_req = match self.active_provider {
                ProviderTab::Modrinth => &self.mr_categories,
                ProviderTab::CurseForge => &self.cf_categories,
            };
            match cat_req {
                Request::Idle => {
                    ui.label(tr("Loading categories…"));
                }
                Request::Loading(_) => {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(tr("Loading…"));
                    });
                }
                Request::Failed(err) => {
                    ui.label(err);
                }
                Request::Ready(cats) => {
                    let cats = cats.clone();
                    let target = if is_mr {
                        &mut self.filters.categories
                    } else {
                        &mut self.filters.cf_categories
                    };
                    for (key, name) in cats {
                        toggle_prism_filter(ui, target, &name, &key);
                    }
                }
            }
        });

        ui.add_space(4.0);

        self.render_version_filters(ui);

        // 4. Environments (Modrinth only)
        if is_mr {
            super::widgets::settings_group_box(ui, "Environments", |ui| {
                let mut client = matches!(
                    self.filters.side,
                    Some(ModSideFilter::ClientSide | ModSideFilter::UniversalSide)
                );
                let mut server = matches!(
                    self.filters.side,
                    Some(ModSideFilter::ServerSide | ModSideFilter::UniversalSide)
                );
                let c_changed = super::widgets::prism_checkbox(ui, &mut client, "Client").changed();
                let s_changed = super::widgets::prism_checkbox(ui, &mut server, "Server").changed();
                if c_changed || s_changed {
                    self.filters.side = match (client, server) {
                        (true, false) => Some(ModSideFilter::ClientSide),
                        (false, true) => Some(ModSideFilter::ServerSide),
                        (true, true) => Some(ModSideFilter::UniversalSide),
                        (false, false) => None,
                    };
                }
            });
            ui.add_space(4.0);
        }

        // 5. Hide installed & Open source
        super::widgets::prism_checkbox(ui, &mut self.filters.hide_installed, "Hide installed items");
        if is_mr {
            super::widgets::prism_checkbox(ui, &mut self.filters.open_source, "Open source only");
        }
        ui.add_space(4.0);

        self.render_release_types(ui);

        // 7. Advanced exclusions (Modrinth disclosures)
        if is_mr {
            ui.add_space(4.0);
            super::widgets::settings_group_box(ui, "Advanced exclusions", |ui| {
                for (label, key) in MODRINTH_DISCLOSURES {
                    toggle_prism_filter(
                        ui,
                        &mut self.filters.exclude_disclosures,
                        label,
                        key,
                    );
                }
            });
        }
    }

    fn render_details_pane(&self, ui: &mut Ui) {
        let Some(sel) = &self.selection else {
            return;
        };
        if let Request::Failed(err) = &sel.details {
            ui.colored_label(
                ui.visuals().error_fg_color,
                format!("Failed to load details: {err}"),
            );
            ui.separator();
        }
        if let Some(details) = sel.details.ready() {
            if let Some(url) = super::browser_ui::safe_http_url(details.website_url.as_deref()) {
                ui.hyperlink_to(&details.title, url);
            } else {
                ui.strong(&details.title);
            }
            let fallback_authors;
            let authors: &[(String, Option<String>)] =
                if details.authors.is_empty() && !sel.project.author.is_empty() {
                    let url = (sel.project.provider == ProviderTab::Modrinth)
                        .then(|| format!("https://modrinth.com/user/{}", sel.project.author));
                    fallback_authors = vec![(sel.project.author.clone(), url)];
                    &fallback_authors
                } else {
                    &details.authors
                };
            if !authors.is_empty() {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    ui.label(tr("by "));
                    for (idx, (name, url)) in authors.iter().enumerate() {
                        if idx > 0 {
                            ui.label(", ");
                        }
                        if let Some(url) = super::browser_ui::safe_http_url(url.as_deref()) {
                            ui.hyperlink_to(name, url);
                        } else {
                            ui.label(name);
                        }
                    }
                });
            }
            if details.archived {
                ui.add_space(4.0);
                ui.label(
                    RichText::new(
                        tr("This project has been archived. It will not receive any further updates unless the author decides to unarchive the project."),
                    )
                    .strong(),
                );
            }
            if !details.donations.is_empty() {
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    ui.label(tr("Donate information: "));
                    for (idx, (platform, url)) in details.donations.iter().enumerate() {
                        if idx > 0 {
                            ui.label(", ");
                        }
                        if let Some(url) = super::browser_ui::safe_http_url(Some(url.as_str())) {
                            ui.hyperlink_to(platform, url);
                        } else {
                            ui.label(platform);
                        }
                    }
                });
            }
            let ext_links: Vec<(&str, &str)> = [
                ("Issues", &details.issues_url),
                ("Wiki", &details.wiki_url),
                ("Source code", &details.source_url),
                ("Discord", &details.discord_url),
            ]
            .into_iter()
            .filter_map(|(k, v)| super::browser_ui::safe_http_url(v.as_deref()).map(|u| (k, u)))
            .collect();
            if !ext_links.is_empty() {
                ui.add_space(4.0);
                ui.label(tr("External links:"));
                for (label, url) in ext_links {
                    ui.hyperlink_to(egui::RichText::new(tr(label)).underline(), url);
                }
            }
            ui.separator();
            super::rich_text::render_project_description(ui, &details.body);
        } else {
            if let Some(url) = super::browser_ui::safe_http_url(sel.project.website_url.as_deref()) {
                ui.hyperlink_to(&sel.project.title, url);
            } else {
                ui.strong(&sel.project.title);
            }
            if !sel.project.author.is_empty() {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    ui.label(tr("by "));
                    if sel.project.provider == ProviderTab::Modrinth {
                        ui.hyperlink_to(
                            &sel.project.author,
                            format!("https://modrinth.com/user/{}", sel.project.author),
                        );
                    } else {
                        ui.label(&sel.project.author);
                    }
                });
            }
            ui.separator();
            ui.label(&sel.project.description);
        }
    }

    fn render_constrained_version_combo(&mut self, ui: &mut Ui, combo_w: f32) {
        ui.allocate_ui_with_layout(
            vec2(combo_w, 22.0),
            Layout::left_to_right(Align::Center),
            |ui| {
                ui.set_min_width(combo_w);
                ui.set_max_width(combo_w);
                ui.shrink_clip_rect(ui.max_rect());
                self.render_version_combo(ui, combo_w);
            },
        );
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
        let filtered_indices: Vec<usize> = match &self.selection {
            Some(sel) => match &sel.versions {
                Request::Ready(vs) => vs
                    .iter()
                    .enumerate()
                    .filter(|(_, v)| self.version_matches_filters(v))
                    .map(|(idx, _)| idx)
                    .collect(),
                _ => Vec::new(),
            },
            None => {
                super::browser_ui::disabled_version_combo(ui, "res_versions_empty", "", combo_w);
                return;
            }
        };
        let Some(sel) = &mut self.selection else {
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
                ui.add(egui::Label::new(tr("Unable to load versions")).truncate())
                    .on_hover_text(err);
                return;
            }
            Request::Ready(vs) => {
                if let Some(idx) = sel.version_index
                    && let Some(v) = vs.get(idx)
                {
                    let is_inst = changing_id.as_deref() == Some(v.id.as_str())
                        || (changing_sha512.is_some() && v.sha512 == changing_sha512);
                    let is_sel = queued_ver_id.as_deref() == Some(v.id.as_str());
                    v.display_label(is_inst, is_sel)
                } else {
                    "No valid version found.".into()
                }
            }
        };
        let prev_idx = sel.version_index;
        let mut updated_selected: Option<(ProviderTab, String, UnifiedVersion)> = None;
        if let Request::Ready(vs) = &sel.versions {
            if filtered_indices.is_empty() {
                super::browser_ui::disabled_version_combo(
                    ui,
                    "res_versions_none",
                    "No valid version found.",
                    combo_w,
                );
            } else {
                egui::ComboBox::from_id_salt("res_versions_combo")
                    .selected_text(label)
                    .width(combo_w)
                    .truncate()
                    .icon(super::browser_ui::combo_chevron_icon)
                    .show_ui(ui, |ui| {
                        ui.set_max_width(combo_w);
                        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
                        for &idx in &filtered_indices {
                            let v = &vs[idx];
                            let is_inst = changing_id.as_deref() == Some(v.id.as_str())
                                || (changing_sha512.is_some() && v.sha512 == changing_sha512);
                            let is_sel = queued_ver_id.as_deref() == Some(v.id.as_str());
                            let label = v.display_label(is_inst, is_sel);
                            ui.selectable_value(&mut sel.version_index, Some(idx), &label)
                                .on_hover_text(label);
                        }
                    });
                if sel.version_index != prev_idx
                    && let Some(new_idx) = sel.version_index
                    && let Some(ver) = vs.get(new_idx)
                {
                    updated_selected =
                        Some((sel.project.provider, sel.project.id.clone(), ver.clone()));
                }
            }
        }
        if let Some((provider, project_id, new_ver)) = updated_selected
            && let Some(queued) = self
                .selected_downloads
                .iter_mut()
                .find(|d| d.project.provider == provider && d.project.id == project_id)
        {
            queued.version = new_ver;
        }
    }

    fn current_selected_version(&self) -> Option<(&UnifiedProject, &UnifiedVersion)> {
        let sel = self.selection.as_ref()?;
        let idx = sel.version_index?;
        let ver = sel.versions.ready()?.get(idx)?;
        Some((&sel.project, ver))
    }

    #[cfg(test)]
    pub(in crate::ui) fn review_checks(&self) -> Vec<bool> {
        let ReviewModalState::Confirming { items, .. } = &self.review_state else { return Vec::new() };
        items.iter().map(|i| i.download.enabled).collect()
    }

    fn show_review_modal(
        &mut self,
        ctx: &Context,
        tx: &mpsc::Sender<super::Event>,
        enabled: bool,
    ) {
        let ReviewModalState::Confirming {
            mut items,
            warnings,
            mut roots_expanded,
        } = std::mem::take(&mut self.review_state)
        else {
            return;
        };

        let plural = self.plural_name();
        let screen = ctx.screen_rect().size();
        let dlg_w = (screen.x * 0.72).clamp(520.0, 780.0);
        let dlg_h = (screen.y * 0.72).clamp(380.0, 560.0);

        let mut close_review = false;
        let mut confirm_ok = false;

        let modal_id = Id::new("resource_review_modal");
        let modal = widgets::show_modal_with_enabled(
            ctx,
            modal_id,
            egui::Modal::default_area(modal_id).interactable(enabled),
            None,
            None,
            enabled,
            |ui| {
            if !enabled {
                ui.disable();
            }
            ui.set_width(dlg_w);
            ui.set_height(dlg_h);
            ui.horizontal(|ui| {
                ui.set_height(22.0);
                ui.label(
                    RichText::new(tr_args("Confirm %1 to download", &[&plural]))
                        .size(13.5)
                        .strong(),
                );
            });
            ui.separator();
            ui.label(tr_args("You're about to download the following %1:", &[&plural]));
            ui.add_space(4.0);

            if !warnings.is_empty() {
                egui::Frame::new()
                    .fill(ui.visuals().faint_bg_color)
                    .stroke(ui.visuals().widgets.noninteractive.bg_stroke)
                    .inner_margin(Margin::same(6))
                    .show(ui, |ui| {
                        for w in &warnings {
                            ui.colored_label(ui.visuals().warn_fg_color, w);
                        }
                    });
                ui.add_space(4.0);
            }

            let has_deps = items.iter().any(|i| !i.required_by.is_empty());
            let tree_h = (dlg_h - 118.0 - if warnings.is_empty() { 0.0 } else { 42.0 }).max(160.0);
            let (base_bg, _) = super::Launcher::prism_base_colors(ui.visuals());
            egui::Frame::new()
                .fill(base_bg)
                .stroke(ui.visuals().widgets.noninteractive.bg_stroke)
                .corner_radius(0.0)
                .inner_margin(Margin::same(4))
                .show(ui, |ui| {
                    ui.set_min_width(dlg_w - 10.0);
                    ui.set_min_height(tree_h);
                    egui::ScrollArea::vertical()
                        .id_salt("review_msg_tree_scroll")
                        .max_height(tree_h)
                        .show(ui, |ui| {
                            let root_arrow = if roots_expanded { "▼" } else { "▶" };
                            ui.horizontal(|ui| {
                                if ui.small_button(root_arrow).clicked() {
                                    roots_expanded = !roots_expanded;
                                }
                                let mut checked = items.iter().all(|item| item.download.enabled);
                                let mixed = !checked && items.iter().any(|item| item.download.enabled);
                                let root = egui::Checkbox::new(&mut checked, RichText::new(tr("Resources")).strong())
                                    .indeterminate(mixed);
                                if ui.add(root).changed() {
                                    for item in &mut items {
                                        item.download.enabled = checked;
                                    }
                                }
                            });
                            if roots_expanded {
                                ui.indent("review_tree_root", |ui| {
                                    for (idx, item) in items.iter_mut().enumerate() {
                                        ui.push_id(idx, |ui| {
                                            ui.horizontal(|ui| {
                                                let arrow = if item.expanded { "▼" } else { "▶" };
                                                if ui.small_button(arrow).clicked() {
                                                    item.expanded = !item.expanded;
                                                }
                                                let cb = super::widgets::prism_checkbox(
                                                    ui,
                                                    &mut item.download.enabled,
                                                    &item.download.project.title,
                                                );
                                                if item.maybe_installed {
                                                    let warn_lbl = ui.label(
                                                        RichText::new("⚠")
                                                            .color(ui.visuals().warn_fg_color),
                                                    );
                                                    let tip = "Mod was disabled as it may be already installed.";
                                                    cb.on_hover_text(tip);
                                                    warn_lbl.on_hover_text(tip);
                                                }
                                            });
                                            if item.expanded {
                                                ui.indent(("review_item_children", idx), |ui| {
                                                    ui.label(tr_args("Filename: %1", &[&item.download.version.filename]));
                                                    ui.label(tr_args("Provider: %1", &[item.download.provider.label()]));
                                                    if !item.required_by.is_empty() {
                                                        ui.label(tr_args("Required by: %1", &[&item.required_by.join(", ")]));
                                                    }
                                                    ui.label(tr_args("Version Type: %1", &[&tr(&item.download.version.version_type)]));
                                                });
                                            }
                                        });
                                    }
                                });
                            }
                        });
                });

            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if has_deps && ui.button(tr("Toggle Dependencies")).clicked() {
                    let enable = items.iter().any(|i| !i.required_by.is_empty() && !i.download.enabled);
                    for item in &mut items {
                        if !item.required_by.is_empty() {
                            item.download.enabled = enable;
                        }
                    }
                }
                ui.label(RichText::new(format!("Only {plural} with a check will be downloaded!")).weak());
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.button(tr("Cancel")).clicked() {
                        close_review = true;
                    }
                    let checked_count = items.iter().filter(|d| d.download.enabled).count();
                    if ui
                        .add_enabled(checked_count > 0, egui::Button::new(tr("OK")))
                        .clicked()
                    {
                        confirm_ok = true;
                    }
                });
            });
        });

        if enabled && (close_review || widgets::dialog_escape(ctx, &modal)) {
            self.review_state = ReviewModalState::Closed;
            self.review_step = false;
            return;
        }

        if enabled && confirm_ok {
            let req_id = self.download_request_id.wrapping_add(1);
            self.download_request_id = req_id;
            self.downloading = true;
            let wake_ctx = ctx.clone();
            let progress =
                TaskProgress::new("Please wait...", Arc::new(move || wake_ctx.request_repaint()));
            progress.set_abortable(true, true);
            self.pending_progress = Some(Arc::clone(&progress));
            self.review_state = ReviewModalState::Closed;
            self.review_step = false;
            let selected: Vec<SelectedDownload> = items
                .into_iter()
                .filter(|d| d.download.enabled)
                .map(|d| d.download)
                .collect();
            spawn_download_batch_with_progress(
                ctx,
                tx,
                req_id,
                selected,
                self.instance_mc_version.clone(),
                self.instance_loaders.clone(),
                false,
                self.installed_ids.clone(),
                self.flame_client.clone(),
                Some(progress),
            );
            return;
        }

        self.review_state = ReviewModalState::Confirming {
            items,
            warnings,
            roots_expanded,
        };
    }
}

enum SelectionButtonState<'a> {
    Disabled(String),
    Ready {
        label: String,
        proj: &'a UnifiedProject,
        ver: &'a UnifiedVersion,
        existing_idx: Option<usize>,
    },
}

const MODRINTH_DISCLOSURES: &[(&str, &str)] = &[
    ("AI content", "ai_content"),
    ("AI content (code)", "ai_content_code"),
    ("AI content (assets)", "ai_content_assets"),
    ("AI content (text)", "ai_content_text"),
    ("AI content (functionality)", "ai_content_functionality"),
    ("Advertisements", "advertisements"),
    ("Epilepsy triggers", "epilepsy_triggers"),
    ("System interactions", "system_interactions"),
    ("Telemetry", "telemetry"),
    ("Telemetry (opt-in)", "telemetry_opt_in"),
    ("Telemetry (opt-out)", "telemetry_opt_out"),
    ("Telemetry (always active)", "telemetry_always_active"),
    ("Derivative work", "derivative_work"),
    ("Paid features", "paid_features"),
    ("Archived", "archived"),
];

impl ResourceBrowserFilters {
    fn needs_remote_requery(&self, other: &Self) -> bool {
        self.mc_versions != other.mc_versions
            || self.loaders != other.loaders
            || self.categories != other.categories
            || self.cf_categories != other.cf_categories
            || self.side != other.side
            || self.exclude_disclosures != other.exclude_disclosures
            || self.open_source != other.open_source
    }
}

fn resource_sort_label(label: &str) -> &str {
    match label {
        "Sort by Total Downloads" => "Sort by Downloads",
        _ => label,
    }
}

fn format_category_label(raw: &str) -> String {
    raw.split(['-', '_'])
        .filter(|w| !w.is_empty())
        .map(|w| {
            let mut chars = w.chars();
            match chars.next() {
                Some(first) => {
                    let mut s = first.to_uppercase().to_string();
                    s.push_str(chars.as_str());
                    s
                }
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn toggle_prism_filter(ui: &mut Ui, list: &mut Vec<String>, label: &str, key: &str) {
    let mut checked = list.iter().any(|entry| entry.eq_ignore_ascii_case(key));
    if super::widgets::prism_checkbox(ui, &mut checked, label).changed() {
        if checked {
            if !list.iter().any(|entry| entry.eq_ignore_ascii_case(key)) {
                list.push(key.to_owned());
            }
        } else {
            list.retain(|entry| !entry.eq_ignore_ascii_case(key));
        }
    }
}

fn build_review_items(
    base_items: &[SelectedDownload],
    deps: Vec<ReviewItem>,
) -> Vec<ReviewItem> {
    let mut out: Vec<ReviewItem> = base_items
        .iter()
        .cloned()
        .map(|download| ReviewItem {
            download,
            required_by: Vec::new(),
            maybe_installed: false,
            expanded: true,
        })
        .collect();
    out.extend(deps);
    out.sort_by(|a, b| {
        let left = a.download.project.title.as_str();
        let right = b.download.project.title.as_str();
        if left.is_ascii() && right.is_ascii() {
            left.bytes()
                .map(|c| c.to_ascii_lowercase())
                .cmp(right.bytes().map(|c| c.to_ascii_lowercase()))
        } else {
            left.to_lowercase().cmp(&right.to_lowercase())
        }
    });
    out
}

fn load_resource_dependency(
    provider: ProviderTab,
    project_id: &str,
    kind: ResourceKind,
    filters: &PackFilters,
    flame_client: Option<&CurseForgeClient>,
    cancelled: &AtomicBool,
) -> Result<(UnifiedProject, UnifiedVersion)> {
    ensure!(!cancelled.load(Ordering::Relaxed), "Dependency lookup cancelled");
    let (project, version) = match provider {
        ProviderTab::Modrinth => {
            let project = modrinth::pack_details_cancellable(project_id, Some(cancelled))?;
            let project = UnifiedProject::from_modrinth(project, kind.modrinth_project_type());
            let version = modrinth::pack_versions_cancellable(&project.id, filters, Some(cancelled))?
                .into_iter().next().map(UnifiedVersion::from_modrinth);
            (project, version)
        }
        ProviderTab::CurseForge => {
            let client = flame_client.context("CurseForge API key is not configured")?;
            let id = project_id.parse()?;
            let project = UnifiedProject::from_curseforge(client.project(id)?);
            ensure!(!cancelled.load(Ordering::Relaxed), "Dependency lookup cancelled");
            let filters = FlameFilters {
                loaders: filters.loaders.clone(),
                minecraft_version: filters.minecraft_versions.first().cloned(),
                ..Default::default()
            };
            let version = client.project_versions(Some(kind.curseforge_class_id()), id, &filters)?
                .into_iter().next().map(UnifiedVersion::from_curseforge);
            (project, version)
        }
    };
    let version = version.with_context(|| format!("No compatible version of {} was found", project.title))?;
    Ok((project, version))
}

#[allow(clippy::too_many_arguments)]
fn spawn_resolve_review_dependencies(
    ctx: &Context,
    tx: &mpsc::Sender<super::Event>,
    req_id: u64,
    base_items: Vec<SelectedDownload>,
    mc_version: String,
    loaders: Vec<String>,
    installed_ids: HashSet<String>,
    installed: dependency_resolution::InstalledDependencies,
    flame_client: Option<Arc<CurseForgeClient>>,
    cancel: Arc<AtomicBool>,
    progress: Option<Arc<TaskProgress>>,
) {
    let (ctx, tx) = (ctx.clone(), tx.clone());
    thread::spawn(move || {
        let (items, warnings) = super::run_guarded(|| Ok(dependency_resolution::resolve(
            &base_items, &mc_version, &loaders, &installed_ids, &installed,
            flame_client.as_deref(), &cancel, progress.as_ref(),
        ))).unwrap_or_else(|error| (build_review_items(&base_items, Vec::new()), vec![format!("{error:#}")]));
        let _ = tx.send(super::Event::ResourceBrowser(
            ResourceBrowserEvent::DependenciesResolved(req_id, items, warnings),
        ));
        ctx.request_repaint();
    });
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
    pending_progress: Option<Arc<TaskProgress>>,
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
            pending_progress: None,
        }
    }

    pub(in crate::ui) fn take_pending_progress(&mut self) -> Option<Arc<TaskProgress>> {
        self.pending_progress.take()
    }

    pub(in crate::ui) fn show_with_enabled(
        &mut self,
        ctx: &Context,
        artwork: &mut super::Artwork,
        root: &Path,
        tx: &mpsc::Sender<super::Event>,
        flame_client: Option<CurseForgeClient>,
        enabled: bool,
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
            .with_buttons([MessageButton::ok(), MessageButton::cancel()])
            .with_default("ok");
            let spec = if report.unavailable_paths.is_empty() {
                spec
            } else {
                spec.with_checkbox("Disable unavailable mods")
            };
            match show_embedded_message_modal_with_enabled(
                ctx,
                artwork,
                root,
                &spec,
                &mut self.failed_msg_state,
                enabled,
            ) {
                MessageBoxResult::Pending => return UpdateDialogAction::KeepOpen,
                MessageBoxResult::Triggered("ok") => {
                    self.disable_unavailable = !report.unavailable_paths.is_empty() && self.failed_msg_state.checked;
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

        let body_enabled = enabled && !self.applying;
        let modal_id = Id::new("resource_update_confirm_modal");
        let modal = widgets::show_modal_with_enabled(
            ctx,
            modal_id,
            egui::Modal::default_area(modal_id).interactable(body_enabled),
            None,
            None,
            body_enabled,
            |ui| {
            if !body_enabled {
                ui.disable();
            }
            ui.set_width(dlg_w);
            ui.set_height(dlg_h);
            ui.heading(tr("Confirm resources to update"));
            ui.separator();

            ui.label(tr("You're about to update the following resources:"));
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
                                            cb.on_hover_text(tr("Mod was disabled as it may be already installed."));
                                        }
                                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                            ui.label(RichText::new(upd.provider.label()).weak());
                                        });
                                    });
                                    ui.indent(("upd_details", idx), |ui| {
                                        ui.label(tr_args("Old version: %1", &[&upd.old_version]));
                                        ui.label(tr_args("New version: %1", &[&format!("{} [{}]", upd.new_version.version_number, tr(&upd.new_version.version_type))]));
                                        if !upd.required_by.is_empty() {
                                            ui.label(tr_args("Required by: %1", &[&upd.required_by.join(", ")]));
                                        }
                                        if let Some(ch) = &upd.new_version.changelog
                                            && !ch.trim().is_empty()
                                        {
                                            let open = self.expanded_changelog == Some(idx);
                                            if ui
                                                .small_button(tr(if open {
                                                    "Hide Changelog"
                                                } else {
                                                    "Changelog of the latest version"
                                                }))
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
                if has_deps && ui.button(tr("Toggle Dependencies")).clicked() {
                    self.show_deps = !self.show_deps;
                }
                ui.label(RichText::new(tr("Only resources with a check will be updated!")).weak());
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.button(tr("Cancel")).clicked() {
                        action = UpdateDialogAction::Closed;
                    }
                    let count = report.updates.iter().filter(|u| u.checked).count();
                    if ui
                        .add_enabled((count > 0 || self.disable_unavailable) && !self.applying, egui::Button::new(tr("OK")))
                        .clicked()
                    {
                        self.applying = true;
                        let wake_ctx = ctx.clone();
                        let progress = TaskProgress::new(
                            "Please wait...",
                            Arc::new(move || wake_ctx.request_repaint()),
                        );
                        progress.set_abortable(true, true);
                        self.pending_progress = Some(Arc::clone(&progress));
                        let selected: Vec<PendingResourceUpdate> =
                            report.updates.iter().filter(|u| u.checked).cloned().collect();
                        spawn_apply_updates_with_progress(
                            ctx,
                            tx,
                            selected,
                            flame_client.map(Arc::new),
                            Some(progress),
                        );
                        if self.disable_unavailable {
                            action = UpdateDialogAction::DisableUnavailableAndApply;
                        }
                    }
                });
            });
        });

        if enabled && widgets::dialog_escape(ctx, &modal) && !self.applying {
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

#[cfg(test)]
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
    old_slug: String,
    version: UnifiedVersion,
    flame_client: Option<Arc<CurseForgeClient>>,
) {
    spawn_replace_single_resource_with_progress(
        ctx,
        tx,
        req_id,
        target_folder,
        kind,
        old_path,
        enabled,
        provider,
        project_name,
        old_slug,
        version,
        flame_client,
        None,
    );
}

#[allow(clippy::too_many_arguments)]
fn spawn_replace_single_resource_with_progress(
    ctx: &Context,
    tx: &mpsc::Sender<super::Event>,
    req_id: u64,
    target_folder: PathBuf,
    _kind: ResourceKind,
    old_path: PathBuf,
    enabled: bool,
    provider: ProviderTab,
    project_name: String,
    old_slug: String,
    version: UnifiedVersion,
    _flame_client: Option<Arc<CurseForgeClient>>,
    progress: Option<Arc<TaskProgress>>,
) {
    let (ctx, tx) = (ctx.clone(), tx.clone());
    thread::spawn(move || {
        let result = super::run_guarded(|| {
            let specs = [StagedDownloadSpec {
                label: &project_name,
                provider,
                version: &version,
                target_folder: &target_folder,
            }];
            let (_stage_dirs, mut outcomes, job_err) =
                stage_resource_downloads_concurrently(&specs, "Resource download", progress.as_ref())?;
            if let Some(err) = job_err {
                return Err(err);
            }
            let staged = match outcomes.pop() {
                Some(StagedOutcome::Staged(s)) => s,
                Some(StagedOutcome::Failed(msg)) => bail!("{project_name}: {msg}"),
                _ => bail!("Missing staged resource for {project_name}"),
            };
            commit_staged_version(
                &target_folder,
                StagedSource::TempPath(staged.temp_path),
                &staged.clean_name,
                provider,
                &project_name,
                &old_slug,
                &version,
                enabled,
                Some(&old_path),
                Some(&old_slug),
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
fn spawn_download_batch_with_progress(
    ctx: &Context,
    tx: &mpsc::Sender<super::Event>,
    req_id: u64,
    mut items: Vec<SelectedDownload>,
    mc_version: String,
    loaders: Vec<String>,
    resolve_deps: bool,
    installed_ids: HashSet<String>,
    flame_client: Option<Arc<CurseForgeClient>>,
    progress: Option<Arc<TaskProgress>>,
) {
    let (ctx, tx) = (ctx.clone(), tx.clone());
    thread::spawn(move || {
        let result = super::run_guarded(|| {
            let is_cancelled = || progress.as_ref().is_some_and(|p| p.is_cancelled());
            ensure!(!is_cancelled(), "Resource download cancelled");

            let mut report = DownloadReport {
                installed: 0,
                warnings: Vec::new(),
                blocked: Vec::new(),
            };
            if resolve_deps {
                let fallback_cancel = AtomicBool::new(false);
                let cancel_flag = progress.as_ref().map_or(&fallback_cancel, |p| p.cancelled_flag());
                resolve_required_dependencies(
                    &mut items,
                    &mc_version,
                    &loaders,
                    &installed_ids,
                    flame_client.as_deref(),
                    &mut report.warnings,
                    cancel_flag,
                );
                ensure!(!is_cancelled(), "Resource download cancelled");
            }

            let mut remote_items = Vec::new();
            for item in items {
                if item.version.download_url.is_none() {
                    report.blocked.push((
                        item.project.title,
                        item.version.filename,
                        item.version.browser_download_url,
                    ));
                } else {
                    remote_items.push(item);
                }
            }
            if remote_items.is_empty() {
                return Ok(report);
            }

            let specs: Vec<StagedDownloadSpec<'_>> = remote_items
                .iter()
                .map(|item| StagedDownloadSpec {
                    label: &item.project.title,
                    provider: item.provider,
                    version: &item.version,
                    target_folder: &item.target_folder,
                })
                .collect();
            let (_stage_dirs, outcomes, job_err) =
                stage_resource_downloads_concurrently(&specs, "Resource download", progress.as_ref())?;

            for (item, outcome) in remote_items.into_iter().zip(outcomes) {
                ensure!(!is_cancelled(), "Resource download cancelled");
                match outcome {
                    StagedOutcome::Staged(staged) => {
                        match commit_staged_version(
                            &item.target_folder,
                            StagedSource::TempPath(staged.temp_path),
                            &staged.clean_name,
                            item.provider,
                            &item.project.title,
                            &item.project.slug,
                            &item.version,
                            item.enabled,
                            None,
                            None,
                        ) {
                            Ok(()) => report.installed += 1,
                            Err(err) => report
                                .warnings
                                .push(format!("{}: {err:#}", item.project.title)),
                        }
                    }
                    StagedOutcome::Failed(msg) => {
                        report
                            .warnings
                            .push(format!("{}: {msg}", item.project.title));
                    }
                    StagedOutcome::NotAttempted => {
                        let fallback = job_err
                            .as_ref()
                            .map_or_else(|| "Download aborted".to_owned(), ToString::to_string);
                        report
                            .warnings
                            .push(format!("{}: {fallback}", item.project.title));
                    }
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

fn resolve_required_dependencies(
    items: &mut Vec<SelectedDownload>,
    mc_version: &str,
    loaders: &[String],
    installed_ids: &HashSet<String>,
    flame_client: Option<&CurseForgeClient>,
    warnings: &mut Vec<String>,
    cancelled: &AtomicBool,
) {
    let (review, dependency_warnings) = dependency_resolution::resolve(
        items, mc_version, loaders, installed_ids, &dependency_resolution::InstalledDependencies::default(),
        flame_client, cancelled, None,
    );
    warnings.extend(dependency_warnings);
    items.extend(review.into_iter()
        .filter(|row| !row.required_by.is_empty() && row.download.enabled)
        .map(|row| row.download));
}

struct StagedDownloadSpec<'a> {
    label: &'a str,
    provider: ProviderTab,
    version: &'a UnifiedVersion,
    target_folder: &'a Path,
}

struct StagedTempFile {
    temp_path: TempPath,
    clean_name: String,
}

enum StagedOutcome {
    Staged(StagedTempFile),
    Failed(String),
    NotAttempted,
}

enum StagedSource {
    TempPath(TempPath),
    #[cfg(test)]
    File(fs::File),
}

fn stage_resource_downloads_concurrently(
    specs: &[StagedDownloadSpec<'_>],
    job_name: &str,
    progress: Option<&Arc<TaskProgress>>,
) -> Result<(Vec<TempDir>, Vec<StagedOutcome>, Option<anyhow::Error>)> {
    let is_cancelled = || progress.is_some_and(|p| p.is_cancelled());
    ensure!(!is_cancelled(), "{job_name} cancelled");

    let mut dir_map: BTreeMap<PathBuf, usize> = BTreeMap::new();
    let mut stage_dirs: Vec<TempDir> = Vec::new();
    let mut spec_stage_indices: Vec<usize> = Vec::with_capacity(specs.len());
    for spec in specs {
        let dir_idx = if let Some(&idx) = dir_map.get(spec.target_folder) {
            idx
        } else {
            fs::create_dir_all(spec.target_folder)?;
            let td = tempfile::Builder::new()
                .prefix(".prism-stage-")
                .tempdir_in(spec.target_folder)?;
            let idx = stage_dirs.len();
            stage_dirs.push(td);
            dir_map.insert(spec.target_folder.to_path_buf(), idx);
            idx
        };
        spec_stage_indices.push(dir_idx);
    }

    if let Some(p) = progress {
        p.set_abortable(true, true);
        if specs.len() == 1 {
            if let Some(url) = specs[0]
                .version
                .download_url
                .as_deref()
                .and_then(|raw| reqwest::Url::parse(raw).ok())
            {
                p.set_status(format!(
                    "Downloading resource:\n{}",
                    truncate_url_human_friendly(&url, 80, true)
                ));
            }
        } else if specs.len() > 1 {
            p.set_status(format!(
                "Executing {} task(s) (0 out of {} are done)",
                specs.len(),
                specs.len()
            ));
        }
    }

    let total = specs.len();
    let slots: Vec<Mutex<StagedOutcome>> = (0..total)
        .map(|_| Mutex::new(StagedOutcome::NotAttempted))
        .collect();
    let work_items: Vec<(&StagedDownloadSpec<'_>, &Path, &Mutex<StagedOutcome>)> = specs
        .iter()
        .zip(spec_stage_indices.iter())
        .zip(slots.iter())
        .map(|((spec, &dir_idx), slot)| (spec, stage_dirs[dir_idx].path(), slot))
        .collect();

    let completed = AtomicUsize::new(0);
    let fallback_cancel = AtomicBool::new(false);
    let cancel_flag = progress.map_or(&fallback_cancel, |p| p.cancelled_flag());
    let job_res = http::run_download_job(
        &work_items,
        DownloadJobOptions::new(job_name, true),
        progress,
        cancel_flag,
        |&(spec, _, _)| {
            spec.version
                .download_url
                .as_deref()
                .and_then(|raw| reqwest::Url::parse(raw).ok())
        },
        |&(spec, stage_dir, slot), step, worker_cancel| {
            *slot.lock().unwrap_or_else(|e| e.into_inner()) = StagedOutcome::NotAttempted;
            match download_version_to_stage(
                spec.provider,
                spec.label,
                spec.version,
                stage_dir,
                worker_cancel,
                Some(step),
            ) {
                Ok(staged) => {
                    *slot.lock().unwrap_or_else(|e| e.into_inner()) = StagedOutcome::Staged(staged);
                    if total > 1
                        && let Some(p) = progress
                    {
                        let done = completed.fetch_add(1, Ordering::Relaxed) + 1;
                        let remaining = total.saturating_sub(done);
                        p.set_status(format!(
                            "Executing {remaining} task(s) ({done} out of {total} are done)"
                        ));
                    }
                    Ok(())
                }
                Err(err) => {
                    if !err.is_cancelled {
                        *slot.lock().unwrap_or_else(|e| e.into_inner()) =
                            StagedOutcome::Failed(err.message.clone());
                    }
                    Err(err)
                }
            }
        },
    );

    if is_cancelled() {
        drop(slots);
        drop(stage_dirs);
        bail!("{job_name} cancelled");
    }

    let outcomes = slots
        .into_iter()
        .map(|slot| slot.into_inner().unwrap_or_else(|e| e.into_inner()))
        .collect();
    Ok((stage_dirs, outcomes, job_res.err()))
}

fn download_version_to_stage(
    provider: ProviderTab,
    project_name: &str,
    version: &UnifiedVersion,
    stage_dir: &Path,
    cancelled: &AtomicBool,
    step: Option<&TaskStepHandle>,
) -> std::result::Result<StagedTempFile, TransferError> {
    if version.filename.is_empty() {
        return Err(TransferError::new(
            None,
            format!("Missing filename for {project_name}"),
        ));
    }
    let clean_name = version.filename.trim().to_owned();
    if clean_name.contains('/') || clean_name.contains('\\') || clean_name.contains("..") {
        return Err(TransferError::new(
            None,
            format!("Unsafe filename {clean_name}"),
        ));
    }

    let temp_path = match provider {
        ProviderTab::Modrinth => {
            let url = version.download_url.as_ref().ok_or_else(|| {
                TransferError::new(None, "Missing Modrinth download URL")
            })?;
            let arch = modrinth::PackArchive {
                url: url.clone(),
                filename: clean_name.clone(),
                size: version.size,
                sha1: version.sha1.clone(),
                sha512: version.sha512.clone(),
            };
            modrinth::download_pack_archive_for_job(&arch, stage_dir, cancelled, step)?
        }
        ProviderTab::CurseForge => {
            let file_id = version.curseforge_file_id.ok_or_else(|| {
                TransferError::new(None, "Missing CurseForge file id")
            })?;
            let project_id = version
                .project_id
                .parse::<u32>()
                .context("Invalid CurseForge project id")
                .map_err(|err| TransferError::from_anyhow(None, err))?;
            let resolved = FlameResolvedFile {
                project_id,
                project_class_id: None,
                file_id,
                file_name: clean_name.clone(),
                target_folder: "mods".into(),
                size: version.size,
                sha1: version.sha1.clone(),
                md5: version.md5.clone(),
                download_url: version.download_url.clone(),
                browser_download_url: version.browser_download_url.clone(),
            };
            curseforge::download_file_for_job(&resolved, stage_dir, cancelled, step)?
        }
    };
    Ok(StagedTempFile {
        temp_path,
        clean_name,
    })
}

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
fn commit_downloaded_version(
    target_folder: &Path,
    tmp: fs::File,
    clean_name: &str,
    provider: ProviderTab,
    project_name: &str,
    slug: &str,
    version: &UnifiedVersion,
    enabled: bool,
    old_path: Option<&Path>,
    old_slug: Option<&str>,
) -> Result<()> {
    commit_staged_version(
        target_folder,
        StagedSource::File(tmp),
        clean_name,
        provider,
        project_name,
        slug,
        version,
        enabled,
        old_path,
        old_slug,
    )
}

#[allow(clippy::too_many_arguments)]
fn commit_staged_version(
    target_folder: &Path,
    source: StagedSource,
    clean_name: &str,
    provider: ProviderTab,
    project_name: &str,
    slug: &str,
    version: &UnifiedVersion,
    enabled: bool,
    old_path: Option<&Path>,
    old_slug: Option<&str>,
) -> Result<()> {
    fs::create_dir_all(target_folder)?;
    let dest_name = if enabled {
        clean_name.to_owned()
    } else {
        format!("{clean_name}.disabled")
    };
    let dest = target_folder.join(&dest_name);

    // Move any replaced resource to a same-filesystem backup so write failures roll back cleanly.
    let backup = if let Some(old) = old_path.filter(|p| !p.as_os_str().is_empty())
        && fs::symlink_metadata(old).is_ok()
    {
        let backup_dir = tempfile::Builder::new()
            .prefix(".prism-backup-")
            .tempdir_in(target_folder)?;
        let backup_entry = backup_dir.path().join("previous");
        fs::rename(old, &backup_entry)
            .with_context(|| format!("Back up {}", old.display()))?;
        Some((backup_dir, backup_entry, old.to_path_buf()))
    } else {
        None
    };

    let write_res = (|| -> Result<PathBuf> {
        match source {
            StagedSource::TempPath(temp_path) => {
                temp_path
                    .persist(&dest)
                    .map_err(|e| anyhow::Error::from(e.error))
                    .with_context(|| format!("Creating {}", dest.display()))?;
            }
            #[cfg(test)]
            StagedSource::File(mut tmp) => {
                let mut staged = tempfile::NamedTempFile::new_in(target_folder)?;
                std::io::copy(&mut tmp, staged.as_file_mut())?;
                staged.as_file().sync_all()?;
                staged
                    .persist(&dest)
                    .map_err(|e| anyhow::Error::from(e.error))
                    .with_context(|| format!("Creating {}", dest.display()))?;
            }
        }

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
        let fallback_slug = old_slug.map(str::trim).filter(|s| !s.is_empty());
        let effective_slug = if !slug.trim().is_empty() {
            slug.trim()
        } else if let Some(prev) = fallback_slug {
            prev
        } else {
            clean_name.trim_end_matches(".jar").trim_end_matches(".zip")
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
        write_pw_toml(target_folder, &meta)
    })();

    let new_toml_path = match write_res {
        Ok(path) => path,
        Err(err) => {
            if let Some((backup_dir, backup_entry, old_orig)) = backup {
                let _ = fs::remove_file(&dest);
                if let Err(restore_err) = fs::rename(&backup_entry, &old_orig) {
                    let preserved = backup_dir.keep();
                    return Err(err.context(format!(
                        "Restore failed ({restore_err}); original resource preserved at {}",
                        preserved.display()
                    )));
                }
            }
            return Err(err);
        }
    };

    if let Some(prev_slug) = old_slug.map(str::trim).filter(|s| !s.is_empty()) {
        let prev_slug = prev_slug.strip_suffix(".pw.toml").unwrap_or(prev_slug);
        if !prev_slug.contains(['/', '\\']) {
            let old_toml = target_folder.join(".index").join(format!("{prev_slug}.pw.toml"));
            if old_toml != new_toml_path && old_toml.is_file() {
                let _ = fs::remove_file(old_toml);
            }
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(in crate::ui) fn spawn_update_check_with_progress(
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
    progress: Option<Arc<TaskProgress>>,
) {
    let (ctx, tx) = (ctx.clone(), tx.clone());
    thread::spawn(move || {
        let outcome = super::run_guarded(|| {
            Ok(check_updates_blocking_with_progress(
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
                progress.as_ref(),
            ))
        });
        let event = match outcome {
            Ok(Some(report)) => ResourceUpdateCheckEvent::Completed(req_id, report),
            Ok(None) | Err(_) => ResourceUpdateCheckEvent::Cancelled(req_id),
        };
        let _ = tx.send(super::Event::ResourceUpdatesChecked(event));
        ctx.request_repaint();
    });
}

#[cfg(test)]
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
    check_updates_blocking_with_progress(
        kind,
        target_folder,
        candidates,
        all_entries,
        used_all,
        mc_version,
        inst_loaders,
        channel,
        include_deps,
        flame_client,
        None,
    )
    .expect("non-cancelled update check")
}

pub(in crate::ui) fn discover_resource_metadata(
    try_modrinth: bool,
    kind: ResourceKind,
    folder: &Path,
    entries: &[ResourceEntry],
    flame_client: Option<&CurseForgeClient>,
    progress: Option<&TaskProgress>,
    cancelled: &AtomicBool,
) -> Option<Vec<ResourceEntry>> {
    use crate::{instances::resources::hash_file_sha512_cancellable, system::task_batch};
    let candidates: Vec<_> = entries.iter().enumerate().filter(|(_, entry)| {
        entry.meta.is_none() && !entry.is_dir && entry.path.parent() == Some(folder)
    }).collect();
    let hashes: BTreeMap<_, _> = task_batch::map(&candidates, task_batch::limit(), |(index, entry)| {
        Ok(if !cancelled.load(Ordering::Relaxed)
            && let Ok(snapshot) = fs::metadata(&entry.path) && snapshot.is_file()
            && let Ok(hash) = hash_file_sha512_cancellable(&entry.path, Some(cancelled))
        {
            Some((*index, (hash, snapshot)))
        } else {
            None
        })
    }, |_| {}).inspect_err(|error| log::error!("Resource hash batch failed: {error:#}")).ok()?
        .into_iter().flatten().collect();
    if hashes.is_empty() || cancelled.load(Ordering::Relaxed) {
        return None;
    }
    if let Some(progress) = progress {
        progress.set_status("Identifying installed files...");
        progress.set_progress(0, None);
    }

    let unique: Vec<_> = hashes.values().map(|(hash, _)| hash.clone())
        .collect::<BTreeSet<_>>().into_iter().collect();
    let mut versions = HashMap::new();
    for batch in unique.chunks(100).filter(|_| try_modrinth) {
        if cancelled.load(Ordering::Relaxed) {
            return None;
        }
        match modrinth::find_installed_versions_by_hash(batch, cancelled) {
            Ok(matches) => versions.extend(matches),
            Err(error) => log::warn!(target: "launcher::jobs", "Identify installed Modrinth files: {error:#}"),
        }
    }
    let mut fingerprints = HashMap::new();
    let mut curseforge_matches = HashMap::new();
    let mut curseforge_files = HashMap::new();
    if let Some(client) = flame_client {
        let unmatched: Vec<_> = hashes.iter().filter_map(|(&index, (hash, _))| {
            (!versions.contains_key(hash)).then_some(index)
        }).collect();
        fingerprints.extend(task_batch::map(&unmatched, task_batch::limit(), |&index| {
            Ok(if !cancelled.load(Ordering::Relaxed)
                && let Ok(mut file) = fs::File::open(&entries[index].path)
                && let Ok(fingerprint) = curseforge::file_fingerprint(&mut file, cancelled)
            {
                Some((index, fingerprint))
            } else {
                None
            })
        }, |_| {}).inspect_err(|error| log::error!("Resource fingerprint batch failed: {error:#}")).ok()?
            .into_iter().flatten());
        let unique: Vec<_> = fingerprints.values().copied().collect::<BTreeSet<_>>().into_iter().collect();
        for batch in unique.chunks(50) {
            if cancelled.load(Ordering::Relaxed) {
                return None;
            }
            match client.match_fingerprints(batch) {
                Ok(matches) => curseforge_matches.extend(matches),
                Err(error) => log::warn!(target: "launcher::jobs", "Identify installed CurseForge files: {error:#}"),
            }
        }
        let references: Vec<_> = curseforge_matches.values().cloned().collect();
        match client.resolve_installed_versions(&references) {
            Ok(files) => curseforge_files.extend(files.into_iter().map(|file| (file.id, file))),
            Err(error) => log::warn!(target: "launcher::jobs", "Read matched CurseForge files: {error:#}"),
        }
    }

    let mut discovered = entries.to_vec();
    for (index, (hash, snapshot)) in hashes {
        if cancelled.load(Ordering::Relaxed) {
            return None;
        }
        let entry = &mut discovered[index];
        let Ok(current) = fs::metadata(&entry.path) else { continue };
        if current.len() != snapshot.len() || current.modified().ok() != snapshot.modified().ok() {
            continue;
        }
        let version = if let Some(version) = versions.get(&hash) {
            UnifiedVersion::from_modrinth(version.clone())
        } else {
            let Some(file) = fingerprints.get(&index)
                .and_then(|fingerprint| curseforge_matches.get(fingerprint))
                .and_then(|reference| curseforge_files.get(&reference.file_id))
                .filter(|file| file.archive.project_class_id == Some(kind.curseforge_class_id()) && file.archive.size == current.len())
            else { continue };
            UnifiedVersion::from_curseforge(file.clone())
        };
        let provider = if version.curseforge_file_id.is_some() { ProviderTab::CurseForge } else { ProviderTab::Modrinth };
        let filename = entry.file_name.strip_suffix(".disabled").unwrap_or(&entry.file_name);
        let (hash_format, file_hash) = if provider == ProviderTab::CurseForge && let Some(sha1) = &version.sha1 {
            ("sha1", sha1.clone())
        } else {
            ("sha512", hash.clone())
        };
        let metadata = PwTomlMetadata {
            slug: format!("{}-{}-{}", provider.as_toml_str(), version.project_id, &hash[..12]),
            name: entry.name.clone(),
            filename: filename.to_owned(),
            side: "both".to_owned(),
            loaders: version.loaders,
            mc_versions: version.game_versions,
            release_type: version.version_type,
            version_number: version.version_number,
            dependencies: version.dependencies.into_iter().filter_map(|dependency| {
                Some(PwTomlDependency { addon_id: dependency.project_id?, dep_type: dependency.dep_type,
                    version: dependency.version_id.unwrap_or_default() })
            }).collect(),
            download_mode: "url".to_owned(),
            download_url: version.download_url.unwrap_or_default(),
            hash_format: hash_format.to_owned(),
            hash: file_hash,
            provider: provider.as_toml_str().to_owned(),
            project_id: version.project_id,
            version_id: version.id,
            ..PwTomlMetadata::default()
        };
        match write_pw_toml(folder, &metadata) {
            Ok(_) => entry.meta = Some(metadata),
            Err(error) => log::warn!(target: "launcher::jobs", "Save metadata for {}: {error:#}", entry.name),
        }
    }
    Some(discovered)
}

#[allow(clippy::too_many_arguments)]
fn check_updates_blocking_with_progress(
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
    progress: Option<&Arc<TaskProgress>>,
) -> Option<ResourceUpdateReport> {
    use crate::{instances::resources::hash_file_sha512_cancellable, system::task_batch};
    let is_cancelled = || progress.is_some_and(|p| p.is_cancelled());
    if is_cancelled() {
        return None;
    }
    let fallback_cancel = AtomicBool::new(false);
    let cancel_flag = progress.map_or(&fallback_cancel, |p| p.cancelled_flag());
    let mut report = ResourceUpdateReport {
        checked_count: candidates.len(),
        first_checked_name: candidates.first().map(|c| c.name.clone()),
        used_all,
        kind,
        updates: Vec::new(),
        failed_checks: Vec::new(),
        unavailable_paths: Vec::new(),
        skipped_no_metadata: Vec::new(),
        warnings: Vec::new(),
    };

    let mut mr_hashes: HashMap<String, (&ResourceEntry, String)> = HashMap::new();
    let mut cf_items: Vec<&ResourceEntry> = Vec::new();
    let mut fallback_loaders: BTreeSet<String> = BTreeSet::new();

    let hashes = task_batch::map(candidates, task_batch::limit(), |entry| {
        Ok(if !cancel_flag.load(Ordering::Relaxed) && !entry.is_dir
            && let Some(meta) = &entry.meta
            && !meta.lock_update && ProviderTab::from_str(&meta.provider) == ProviderTab::Modrinth
            && !(meta.hash_format.eq_ignore_ascii_case("sha512") && !meta.hash.is_empty())
        {
            Some(hash_file_sha512_cancellable(&entry.path, Some(cancel_flag)))
        } else {
            None
        })
    }, |_| {}).inspect_err(|error| log::error!("Resource update hash batch failed: {error:#}")).ok()?;
    for (entry, hash) in candidates.iter().zip(hashes) {
        if is_cancelled() {
            return None;
        }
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
        if inst_loaders.is_empty() {
            for l in &meta.loaders {
                fallback_loaders.insert(l.clone());
            }
        }
        if ProviderTab::from_str(&meta.provider) == ProviderTab::Modrinth {
            let hash = match hash {
                None => meta.hash.to_ascii_lowercase(),
                Some(Ok(hash)) => hash,
                Some(Err(error)) => {
                    report.failed_checks.push((entry.name.clone(), format!("Hash error: {error}"), None));
                    continue;
                }
            };
            mr_hashes.insert(hash, (entry, meta.version_number.clone()));
        } else {
            cf_items.push(entry);
        }
    }
    let effective_loaders: Vec<String> = if kind.is_mod_like() {
        if !inst_loaders.is_empty() {
            inst_loaders.to_vec()
        } else {
            fallback_loaders.into_iter().collect()
        }
    } else {
        Vec::new()
    };

    let has_cf_client = flame_client.is_some();
    let total_checks = mr_hashes.len() + if has_cf_client { cf_items.len() } else { 0 };
    if let Some(p) = progress {
        p.set_abortable(true, true);
        p.set_status("Checking for updates...");
        p.set_progress(0, Some(total_checks as u64));
    }

    if !cf_items.is_empty() && !has_cf_client {
        report.failed_checks.push((
            "CurseForge".into(),
            "CurseForge API key is not configured.".into(),
            None,
        ));
    }

    enum CheckWork<'a> {
        ModrinthBatch,
        CurseForge(&'a ResourceEntry),
    }

    let mut work: Vec<CheckWork<'_>> = Vec::new();
    if !mr_hashes.is_empty() {
        work.push(CheckWork::ModrinthBatch);
    }
    if has_cf_client {
        for entry in &cf_items {
            work.push(CheckWork::CurseForge(entry));
        }
    }

    let mr_result: Mutex<Option<Result<HashMap<String, PackVersion>>>> = Mutex::new(None);
    let cf_results: Vec<Mutex<Option<Result<Vec<FlameVersion>>>>> =
        (0..cf_items.len()).map(|_| Mutex::new(None)).collect();
    let mut work_slots: Vec<(CheckWork<'_>, usize)> = Vec::with_capacity(work.len());
    let mut cf_idx = 0usize;
    for item in work {
        match item {
            CheckWork::ModrinthBatch => work_slots.push((CheckWork::ModrinthBatch, 0)),
            CheckWork::CurseForge(entry) => {
                work_slots.push((CheckWork::CurseForge(entry), cf_idx));
                cf_idx += 1;
            }
        }
    }

    let mr_hashes_keys: Vec<String> = mr_hashes.keys().cloned().collect();
    let game_versions = if mc_version.is_empty() {
        Vec::new()
    } else {
        vec![mc_version.to_owned()]
    };
    let cf_filters = FlameFilters {
        loaders: effective_loaders.clone(),
        minecraft_version: (!mc_version.is_empty()).then(|| mc_version.to_owned()),
        categories: Vec::new(),
        release_types: match channel {
            UpdateChannel::ReleasesOnly => vec!["Release".into()],
            UpdateChannel::ReleasesAndBetas => vec!["Release".into(), "Beta".into()],
            UpdateChannel::AllReleases => Vec::new(),
        },
    };
    let work_count = work_slots.len();
    let done_checks = AtomicUsize::new(0);
    let modrinth_api = modrinth::api_base();

    if !work_slots.is_empty() {
        let _ = http::run_download_job(
            &work_slots,
            DownloadJobOptions {
                job_name: "Checking for updates...",
                workers: task_batch::limit(),
                max_tries: 0,
                ask_retry: false,
            },
            progress,
            cancel_flag,
            |(item, _)| {
                if work_count <= 1 {
                    return None;
                }
                match item {
                    CheckWork::ModrinthBatch => {
                        reqwest::Url::parse(&format!("{modrinth_api}/version_files/update")).ok()
                    }
                    CheckWork::CurseForge(_) => None,
                }
            },
            |(item, slot_idx), step, worker_cancel| {
                if worker_cancel.load(Ordering::Relaxed) || is_cancelled() {
                    return Err(TransferError::cancelled(None));
                }
                match item {
                    CheckWork::ModrinthBatch => {
                        if work_count == 1 {
                            step.set_status("Checking for updates...");
                        } else {
                            step.set_status("Checking Modrinth updates...");
                        }
                        let res = modrinth::check_updates_by_hash_cancellable(
                            &mr_hashes_keys,
                            "sha512",
                            &effective_loaders,
                            &game_versions,
                            Some(worker_cancel),
                        );
                        let ok = res.is_ok();
                        let err_msg = res.as_ref().err().map(|e| format!("{e:#}"));
                        *mr_result.lock().unwrap_or_else(|e| e.into_inner()) = Some(res);
                        if work_count == 1
                            && let Some(p) = progress
                        {
                            let done = done_checks.fetch_add(mr_hashes_keys.len(), Ordering::Relaxed)
                                + mr_hashes_keys.len();
                            p.set_progress(done as u64, Some(total_checks as u64));
                        }
                        if ok {
                            Ok(())
                        } else {
                            Err(TransferError::new(
                                None,
                                err_msg.unwrap_or_else(|| "Modrinth update check failed".to_owned()),
                            ))
                        }
                    }
                    CheckWork::CurseForge(entry) => {
                        let Some(meta) = &entry.meta else {
                            return Ok(());
                        };
                        let Ok(cf_id) = meta.project_id.parse::<u32>() else {
                            return Ok(());
                        };
                        if work_count == 1 {
                            step.set_status("Checking for updates...");
                        } else {
                            step.set_status(format!("Checking {}...", entry.name));
                        }
                        let client = flame_client.expect("has_cf_client checked");
                        let res = client.project_versions(
                            Some(kind.curseforge_class_id()),
                            cf_id,
                            &cf_filters,
                        );
                        let ok = res.is_ok();
                        let err_msg = res.as_ref().err().map(|e| format!("{e:#}"));
                        *cf_results[*slot_idx].lock().unwrap_or_else(|e| e.into_inner()) = Some(res);
                        if work_count == 1
                            && let Some(p) = progress
                        {
                            let done = done_checks.fetch_add(1, Ordering::Relaxed) + 1;
                            p.set_progress(done as u64, Some(total_checks as u64));
                        }
                        if ok {
                            Ok(())
                        } else {
                            Err(TransferError::new(
                                None,
                                err_msg.unwrap_or_else(|| "CurseForge update check failed".to_owned()),
                            ))
                        }
                    }
                }
            },
        );
    }

    if is_cancelled() {
        return None;
    }

    if let Some(mr_outcome) = mr_result.into_inner().unwrap_or_else(|e| e.into_inner()) {
        match mr_outcome {
            Ok(map) => {
                for (old_hash, (entry, old_ver)) in mr_hashes {
                    let Some(latest) = map.get(&old_hash).or_else(|| {
                        map.iter()
                            .find(|(k, _)| k.eq_ignore_ascii_case(&old_hash))
                            .map(|(_, v)| v)
                    }) else {
                        let reason = if kind.is_mod_like() {
                            "No valid version found for this resource. It's probably unavailable for the current game version / mod loader."
                        } else {
                            "No valid version found for this resource. It's probably unavailable for the current game version."
                        };
                        report.failed_checks.push((entry.name.clone(), reason.into(), None));
                        if entry.enabled {
                            report.unavailable_paths.push(entry.path.clone());
                        }
                        continue;
                    };
                    if !channel.matches(&latest.version_type) {
                        continue;
                    }
                    let u_ver = UnifiedVersion::from_modrinth(latest.clone());
                    if u_ver
                        .sha512
                        .as_deref()
                        .is_some_and(|h| h.eq_ignore_ascii_case(&old_hash))
                    {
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

    if has_cf_client {
        for (entry, slot) in cf_items.into_iter().zip(cf_results) {
            let Some(res) = slot.into_inner().unwrap_or_else(|e| e.into_inner()) else {
                continue;
            };
            let Some(meta) = &entry.meta else { continue };
            match res {
                Ok(vs) => {
                    let Some(latest) = vs.into_iter().next() else {
                        continue;
                    };
                    let project_id = latest.archive.project_id;
                    let file_id = latest.id;
                    let mut u_ver = UnifiedVersion::from_curseforge(latest);
                    if !channel.matches(&u_ver.version_type) {
                        continue;
                    }
                    let same_hash = (meta.hash_format.eq_ignore_ascii_case("sha1")
                        && u_ver
                            .sha1
                            .as_deref()
                            .is_some_and(|h| h.eq_ignore_ascii_case(&meta.hash)))
                        || (meta.hash_format.eq_ignore_ascii_case("md5")
                            && u_ver
                                .md5
                                .as_deref()
                                .is_some_and(|h| h.eq_ignore_ascii_case(&meta.hash)));
                    if u_ver.id == meta.version_id || same_hash {
                        continue;
                    }
                    if is_cancelled() {
                        return None;
                    }
                    if let Some(client) = flame_client {
                        match client.pack_changelog(project_id, file_id) {
                            Ok(text) if !text.trim().is_empty() => u_ver.changelog = Some(text),
                            Ok(_) => {}
                            Err(error) => log::warn!(target: "launcher::jobs", "Read CurseForge changelog for {project_id}/{file_id}: {error:#}"),
                        }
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
    }

    if include_deps && kind.is_mod_like() {
        let mut installed_pids: HashSet<_> = all_entries
            .iter().chain(candidates)
            .filter_map(|e| e.meta.as_ref())
            .filter(|meta| !meta.project_id.is_empty())
            .map(|meta| (ProviderTab::from_str(&meta.provider), meta.project_id.clone()))
            .collect();
        let filters = PackFilters {
            loaders: inst_loaders.to_vec(),
            minecraft_versions: if mc_version.is_empty() {
                Vec::new()
            } else {
                vec![mc_version.to_owned()]
            },
            ..Default::default()
        };
        let mut needed: BTreeMap<(ProviderTab, String), Vec<String>> = BTreeMap::new();
        for entry in candidates {
            if let Some(meta) = &entry.meta {
                for dep in &meta.dependencies {
                    let key = (ProviderTab::from_str(&meta.provider), dep.addon_id.clone());
                    if dep.dep_type == "required" && !installed_pids.contains(&key) {
                        needed
                            .entry(key)
                            .or_default()
                            .push(entry.name.clone());
                    }
                }
            }
        }
        if !needed.is_empty()
            && let Some(p) = progress
        {
            p.set_status("Checking for dependencies...");
        }
        for ((provider, dep_pid), req_by) in needed {
            if is_cancelled() {
                return None;
            }
            if !installed_pids.insert((provider, dep_pid.clone())) {
                continue;
            }
            match load_resource_dependency(provider, &dep_pid, kind, &filters, flame_client, cancel_flag) {
                Ok((project, version)) => {
                    report.updates.push(PendingResourceUpdate {
                        name: project.title,
                        old_path: PathBuf::new(),
                        enabled: true,
                        provider,
                        old_version: "Not installed".into(),
                        new_version: version,
                        slug: project.slug,
                        required_by: req_by,
                        maybe_installed: false,
                        checked: true,
                        target_folder: target_folder.to_path_buf(),
                    });
                }
                Err(_) if is_cancelled() => return None,
                Err(error) => report.warnings.push(format!(
                    "{} dependency {dep_pid} (required by {}): {error:#}",
                    provider.label(), req_by.join(", "),
                )),
            }
        }
    }

    if is_cancelled() {
        return None;
    }
    report.updates.sort_by_cached_key(|update| update.name.to_lowercase());
    Some(report)
}

#[cfg(test)]
fn spawn_apply_updates(
    ctx: &Context,
    tx: &mpsc::Sender<super::Event>,
    updates: Vec<PendingResourceUpdate>,
    flame_client: Option<Arc<CurseForgeClient>>,
) {
    spawn_apply_updates_with_progress(ctx, tx, updates, flame_client, None);
}

fn spawn_apply_updates_with_progress(
    ctx: &Context,
    tx: &mpsc::Sender<super::Event>,
    updates: Vec<PendingResourceUpdate>,
    _flame_client: Option<Arc<CurseForgeClient>>,
    progress: Option<Arc<TaskProgress>>,
) {
    let (ctx, tx) = (ctx.clone(), tx.clone());
    thread::spawn(move || {
        let result = super::run_guarded(|| {
            let is_cancelled = || progress.as_ref().is_some_and(|p| p.is_cancelled());
            ensure!(!is_cancelled(), "Resource update cancelled");

            let mut applied = 0usize;
            let mut warnings = Vec::new();
            let mut remote_updates = Vec::new();
            for upd in updates {
                if upd.new_version.download_url.is_none() {
                    warnings.push(format!(
                        "{} ({}): download disallowed for third-party launchers",
                        upd.name, upd.new_version.filename
                    ));
                } else {
                    remote_updates.push(upd);
                }
            }
            if remote_updates.is_empty() {
                return Ok((format!("Updated {applied} resource(s)."), warnings));
            }

            let remote_count = remote_updates.len();
            let specs: Vec<StagedDownloadSpec<'_>> = remote_updates
                .iter()
                .map(|upd| StagedDownloadSpec {
                    label: &upd.name,
                    provider: upd.provider,
                    version: &upd.new_version,
                    target_folder: &upd.target_folder,
                })
                .collect();
            let (_stage_dirs, outcomes, job_err) =
                stage_resource_downloads_concurrently(&specs, "Resource update", progress.as_ref())?;

            let mut first_commit_err: Option<anyhow::Error> = None;
            for (upd, outcome) in remote_updates.into_iter().zip(outcomes) {
                ensure!(!is_cancelled(), "Resource update cancelled");
                match outcome {
                    StagedOutcome::Staged(staged) => {
                        let old_path = (!upd.old_path.as_os_str().is_empty())
                            .then_some(upd.old_path.as_path());
                        let old_slug = (!upd.slug.is_empty()).then_some(upd.slug.as_str());
                        match commit_staged_version(
                            &upd.target_folder,
                            StagedSource::TempPath(staged.temp_path),
                            &staged.clean_name,
                            upd.provider,
                            &upd.name,
                            &upd.slug,
                            &upd.new_version,
                            upd.enabled,
                            old_path,
                            old_slug,
                        ) {
                            Ok(()) => applied += 1,
                            Err(err) => {
                                warnings.push(format!("{}: {err:#}", upd.name));
                                first_commit_err.get_or_insert(err);
                            }
                        }
                    }
                    StagedOutcome::Failed(msg) => {
                        warnings.push(format!("{}: {msg}", upd.name));
                    }
                    StagedOutcome::NotAttempted => {
                        let fallback = job_err
                            .as_ref()
                            .map_or_else(|| "Download aborted".to_owned(), ToString::to_string);
                        warnings.push(format!("{}: {fallback}", upd.name));
                    }
                }
            }

            if applied == 0 && remote_count > 0
                && let Some(err) = job_err.or(first_commit_err)
            {
                return Err(err);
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
    fn unindexed_resources_match_modrinth_and_fall_back_to_curseforge() -> Result<()> {
        use std::io::{BufRead, BufReader, Read, Write};
        use std::net::TcpListener;

        let temp = tempfile::tempdir()?;
        let folder = temp.path();
        let modrinth_path = folder.join("manually-added-a.jar");
        let curseforge_path = folder.join("manually-added-b.jar.disabled");
        fs::write(&modrinth_path, b"Modrinth fixture")?;
        fs::write(&curseforge_path, b"CurseForge fixture")?;
        fs::write(folder.join("unrecognized.jar"), b"Unknown content")?;
        let kind = ResourceKind::Mods;
        let entries = crate::instances::resources::scan_resources_cached(folder, kind, None, None, None)?.entries;
        let cancel = AtomicBool::new(false);
        let modrinth_hash = hash_file_sha512(&modrinth_path)?;
        let modrinth_size = fs::metadata(&modrinth_path)?.len();
        let curseforge_hash = curseforge::file_fingerprint(&mut fs::File::open(&curseforge_path)?, &cancel)?;
        let curseforge_size = fs::metadata(&curseforge_path)?.len();
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let address = listener.local_addr()?;
        let api = format!("http://{address}/v2");
        let _endpoint = crate::build_config::EnvVarGuard::set("PRISM_MODRINTH_API_URL", &api);
        let client = CurseForgeClient::with_builder(
            "fixture-key", &format!("http://{address}/v1"), reqwest::blocking::Client::builder(),
        )?;
        let server = thread::spawn(move || {
            for path in ["/v2/version_files", "/v1/fingerprints/432", "/v1/mods/files", "/v1/mods"] {
                let (mut socket, _) = listener.accept().unwrap();
                socket.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
                let mut reader = BufReader::new(&mut socket);
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                assert!(line.starts_with(&format!("POST {path} ")), "{line}");
                let mut length = 0;
                loop {
                    line.clear();
                    reader.read_line(&mut line).unwrap();
                    if line.trim().is_empty() { break; }
                    if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        length = value.trim().parse().unwrap();
                    }
                }
                let mut body = vec![0; length];
                reader.read_exact(&mut body).unwrap();
                let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
                let response = match path {
                    "/v2/version_files" => {
                        assert_eq!(body["hashes"].as_array().unwrap().len(), 3);
                        serde_json::json!({(&modrinth_hash): {
                            "id": "mr-version", "project_id": "mr-project", "name": "Release",
                            "version_number": "2.0", "version_type": "release",
                            "date_published": "2026-01-01T00:00:00Z", "loaders": ["fabric"],
                            "game_versions": ["1.21.1"],
                            "files": [{"filename": "a.jar", "primary": true, "size": modrinth_size,
                                "url": "https://cdn.modrinth.com/data/a.jar", "hashes": {"sha512": &modrinth_hash}}]
                        }})
                    }
                    "/v1/fingerprints/432" => {
                        let hashes = body["fingerprints"].as_array().unwrap();
                        assert_eq!(hashes.len(), 2);
                        assert!(hashes.contains(&serde_json::json!(curseforge_hash)));
                        serde_json::json!({"data":{"exactMatches":[{"file":{
                            "id": 801, "modId": 800, "fileFingerprint": curseforge_hash, "isAvailable": true
                        }}]}})
                    }
                    "/v1/mods/files" => serde_json::json!({"data":[{
                        "id": 801, "modId": 800, "displayName": "Forge file", "fileName": "b.jar", "fileLength": curseforge_size,
                        "gameVersions":["1.21.1","Forge"], "releaseType": 1,
                        "dependencies": [{"modId": 900, "relationType": 3}]
                    }]}),
                    _ => serde_json::json!({"data":[{"id":800,"name":"Forge Project","classId":6}]}),
                }.to_string();
                write!(socket, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response}", response.len()).unwrap();
            }
        });
        discover_resource_metadata(true, kind, folder, &entries, Some(&client), None, &cancel).context("Metadata lookup")?;
        server.join().unwrap();
        let indexed = crate::instances::resources::scan_resources_cached(folder, kind, None, None, None)?.entries;
        let modrinth = indexed.iter().find(|entry| entry.path == modrinth_path).and_then(|entry| entry.meta.as_ref()).context("Modrinth metadata")?;
        assert_eq!(modrinth.project_id, "mr-project");
        let curseforge = indexed.iter().find(|entry| entry.path == curseforge_path).and_then(|entry| entry.meta.as_ref()).context("CurseForge metadata")?;
        assert_eq!(curseforge.project_id, "800");
        assert_eq!(curseforge.filename, "manually-added-b.jar");
        assert_eq!(curseforge.dependencies[0].addon_id, "900");
        assert!(indexed.iter().find(|entry| entry.file_name == "unrecognized.jar").unwrap().meta.is_none());
        Ok(())
    }

    #[test]
    #[ignore = "identifies files against the production Modrinth and configured CurseForge APIs"]
    fn live_resource_discovery_indexes_renamed_modern_and_legacy_files() -> Result<()> {
        let root = tempfile::tempdir()?;
        let folder = root.path();
        let cancelled = AtomicBool::new(false);
        let modrinth = modrinth::pack_details("sodium")?;
        let modern = modrinth::pack_versions(&modrinth.id, &PackFilters {
            loaders: vec!["fabric".into()], minecraft_versions: vec!["1.21.1".into()], ..Default::default()
        })?.into_iter().next().context("Missing a public Sodium file")?;
        let client = CurseForgeClient::from_config()?;
        let legacy = client.file_archive(Some(6), 229876, 2483393)?;
        let modern_path = folder.join("modern-renamed.jar");
        let legacy_path = folder.join("legacy-renamed.jar.disabled");
        let local_path = folder.join("local-unmatched.jar");
        std::io::copy(&mut modrinth::download_pack_archive(&modern.archive, &cancelled, |_, _| {})?,
            &mut fs::File::create(&modern_path)?)?;
        std::io::copy(&mut curseforge::download_file(&legacy, &cancelled, |_, _| {})?,
            &mut fs::File::create(&legacy_path)?)?;
        fs::write(&local_path, b"Unmatched Prism fixture")?;
        let scan = || crate::instances::resources::scan_resources(folder, ResourceKind::Mods);
        discover_resource_metadata(true, ResourceKind::Mods, folder, &scan()?, Some(&client), None, &cancelled)
            .context("Resource identification cancelled")?;
        let entries = scan()?;
        let find = |path: &Path| entries.iter().find(|entry| entry.path == path).context("Missing resource row");
        let current = find(&modern_path)?.meta.as_ref().context("Modrinth metadata was not found")?;
        assert_eq!((&current.project_id, &current.version_id), (&modrinth.id, &modern.id));
        let old = find(&legacy_path)?;
        assert!(!old.enabled);
        let old = old.meta.as_ref().context("CurseForge metadata was not found")?;
        assert_eq!((old.project_id.as_str(), old.version_id.as_str()), ("229876", "2483393"));
        assert!(old.mc_versions.iter().any(|version| version == "1.12.2"));
        assert!(find(&local_path)?.meta.is_none());
        Ok(())
    }

    #[test]
    fn update_check_skips_locked_and_empty_metadata() {
        let temp = tempfile::tempdir().unwrap();
        let locked_entry = ResourceEntry {
            hard_linked: false,
            mod_loader: String::new(),
            path: temp.path().join("sodium.jar"),
            file_name: "sodium.jar".into(),
            internal_id: "sodium".into(),
            name: "Sodium".into(),
            version: "0.6.0".into(),
            pack_format: None,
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
            mod_loader: String::new(),
            path: temp.path().join("manual.jar"),
            file_name: "manual.jar".into(),
            internal_id: "manual".into(),
            name: "Manual Mod".into(),
            version: "1.0".into(),
            pack_format: None,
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

    fn test_find_text_rect(out: &egui::FullOutput, needle: &str) -> Option<egui::Rect> {
        fn visit(shape: &egui::Shape, needle: &str) -> Option<egui::Rect> {
            match shape {
                egui::Shape::Text(t) if t.galley.job.text == needle => {
                    Some(t.galley.rect.translate(t.pos.to_vec2()))
                }
                egui::Shape::Vec(items) => items.iter().find_map(|s| visit(s, needle)),
                _ => None,
            }
        }
        out.shapes.iter().find_map(|c| visit(&c.shape, needle))
    }

    #[test]
    fn modal_and_pane_bounds_stay_constant_when_switching_and_loading_mods() {
        let root = tempfile::tempdir().unwrap();
        let ctx = Context::default();
        ctx.all_styles_mut(|s| s.animation_time = 0.0);
        let mut artwork = super::super::Artwork::new(&ctx);
        let (tx, _rx) = mpsc::channel();

        let mut browser = ResourceBrowserModal::new_download(
            ResourceKind::Mods,
            root.path().join("mods"),
            "1.21.1".into(),
            vec!["fabric".into()],
            HashSet::new(),
            false,
            None,
        );
        browser.search_request = Request::Ready(());
        browser.submitted_query = Some(String::new());
        browser.projects = vec![
            UnifiedProject {
                provider: ProviderTab::Modrinth,
                id: "mod-wide".into(),
                slug: "mod-wide".into(),
                title: "Wide Content Mod".into(),
                description: "Short loading summary.".into(),
                author: "tester".into(),
                icon_url: None,
                website_url: Some("https://modrinth.com/mod/mod-wide".into()),
            },
            UnifiedProject {
                provider: ProviderTab::Modrinth,
                id: "mod-simple".into(),
                slug: "mod-simple".into(),
                title: "Simple Mod".into(),
                description: "Another short loading summary.".into(),
                author: "tester".into(),
                icon_url: None,
                website_url: Some("https://modrinth.com/mod/mod-simple".into()),
            },
        ];

        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(1000.0, 700.0));
        let mut sim_time = 1.0_f64;
        let mut render = |browser: &mut ResourceBrowserModal, events: Vec<egui::Event>| {
            sim_time += 0.05;
            let out = ctx.run(
                egui::RawInput {
                    screen_rect: Some(screen),
                    events,
                    time: Some(sim_time),
                    ..Default::default()
                },
                |ctx| {
                    let _ = browser.show(ctx, &tx, &mut artwork, root.path(), false);
                },
            );
            let modal_rect = egui::AreaState::load(&ctx, Id::new("resource_download_modal"))
                .expect("modal rect")
                .rect();
            (out, modal_rect)
        };
        let click = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };

        let _ = render(&mut browser, vec![]);
        let (base_out, base_rect) = render(&mut browser, vec![]);
        let base_ver_lbl = test_find_text_rect(&base_out, "Version selected:").unwrap();
        let base_sort_lbl = test_find_text_rect(&base_out, "Sort by Relevance").unwrap();
        let base_select_lbl = test_find_text_rect(&base_out, "Select mod for download").unwrap();

        let projects = std::mem::take(&mut browser.projects);
        browser.search_request = Request::Loading(1000);
        for (offset, status) in [(0, "Searching Modrinth…"), (20, "Loading more results…")] {
            browser.search_offset = offset;
            if offset > 0 {
                browser.projects.clone_from(&projects);
            }
            let (loading_out, loading_rect) = render(&mut browser, vec![]);
            let sort = test_find_text_rect(&loading_out, "Sort by Relevance").unwrap();
            let select = test_find_text_rect(&loading_out, "Select mod for download").unwrap();
            let status = test_find_text_rect(&loading_out, status).unwrap();
            assert_eq!(loading_rect, base_rect);
            assert_eq!(sort, base_sort_lbl);
            assert_eq!(select, base_select_lbl);
            assert!(status.top() > sort.bottom());
            assert!(status.right() < select.left());
            assert!((status.center().y - select.center().y).abs() <= 1.5);
        }
        browser.projects = projects;
        browser.search_offset = 0;
        browser.search_request = Request::Ready(());
        let (ready_out, _) = render(&mut browser, vec![]);
        assert!(test_find_text_rect(&ready_out, "Searching Modrinth…").is_none());
        assert!(test_find_text_rect(&ready_out, "Loading more results…").is_none());

        let assert_stable = |out: &egui::FullOutput, rect: egui::Rect, step: &str| {
            assert!(
                (rect.width() - base_rect.width()).abs() <= 0.5
                    && (rect.height() - base_rect.height()).abs() <= 0.5
                    && (rect.min.x - base_rect.min.x).abs() <= 0.5
                    && (rect.min.y - base_rect.min.y).abs() <= 0.5,
                "modal shifted at {step}: expected {base_rect:?}, got {rect:?}"
            );
            let ver_lbl = test_find_text_rect(out, "Version selected:").unwrap();
            assert!(
                (ver_lbl.min.x - base_ver_lbl.min.x).abs() <= 0.5,
                "'Version selected:' shifted at {step}: expected {}, got {}",
                base_ver_lbl.min.x,
                ver_lbl.min.x
            );
            let sort_lbl = test_find_text_rect(out, "Sort by Relevance").unwrap();
            assert!(
                (sort_lbl.min.x - base_sort_lbl.min.x).abs() <= 0.5,
                "sort label shifted at {step}: expected {}, got {}",
                base_sort_lbl.min.x,
                sort_lbl.min.x
            );
        };

        // 1. Click "Wide Content Mod" -> loading state
        let wide_pos = test_find_text_rect(&base_out, "Wide Content Mod").unwrap().center();
        let (out_d, r_d) = render(&mut browser, vec![egui::Event::PointerMoved(wide_pos), click(wide_pos, true)]);
        assert_stable(&out_d, r_d, "click down wide");
        let (out_u, r_u) = render(&mut browser, vec![click(wide_pos, false)]);
        assert_stable(&out_u, r_u, "wide loading frame 1");
        let (out_l, r_l) = render(&mut browser, vec![]);
        assert_stable(&out_l, r_l, "wide loading frame 2");

        // 2. Deliver wide details + long version using exact in-flight request IDs
        let (det_id, ver_id) = {
            let sel = browser.selection.as_ref().expect("wide mod selected");
            match (&sel.details, &sel.versions) {
                (Request::Loading(d), Request::Loading(v)) => (*d, *v),
                _ => panic!("expected loading details and versions"),
            }
        };
        let _ = browser.receive(
            ResourceBrowserEvent::Versions(
                ver_id,
                ProviderTab::Modrinth,
                "mod-wide".into(),
                Ok(vec![UnifiedVersion {
                    id: "v-wide".into(),
                    project_id: "mod-wide".into(),
                    name: "extremely-long-version-name-1.2.3+mc1.21.1-fabric-build.99999999999999999".into(),
                    version_number: "1.2.3+mc1.21.1-fabric-build.99999999999999999".into(),
                    version_type: "Release".into(),
                    game_versions: vec!["1.21.1".into()],
                    loaders: vec!["fabric".into()],
                    changelog: None,
                    filename: "mod-wide.jar".into(),
                    size: 1024,
                    download_url: Some("https://cdn.modrinth.com/mod-wide.jar".into()),
                    browser_download_url: None,
                    sha1: None,
                    sha512: None,
                    md5: None,
                    curseforge_file_id: None,
                    dependencies: Vec::new(),
                }]),
            ),
            &ctx,
            &tx,
        );
        let _ = browser.receive(
            ResourceBrowserEvent::Details(
                det_id,
                ProviderTab::Modrinth,
                "mod-wide".into(),
                Ok(UnifiedDetails {
                    title: "Wide Content Mod".into(),
                    authors: vec![("tester".into(), None)],
                    body: "\
| ColOneHeaderLong | ColTwoHeaderLong | ColThreeHeaderLong | ColFourHeaderLong | ColFiveHeaderLong |\n\
| --- | --- | --- | --- | --- |\n\
| ValueOneLongCell | ValueTwoLongCell | ValueThreeLongCell | ValueFourLongCell | ValueFiveLongCell |\n\n\
| SecondTableA | SecondTableB | SecondTableC | SecondTableD | SecondTableE |\n\
| --- | --- | --- | --- | --- |\n\
| AlphaLongVal | BetaLongVal | GammaLongVal | DeltaLongVal | EpsilonLongVal |\n\n\
- Intro text ![badge](https://example.invalid/badge-1.png) trailing text that continues after the badge\n\n\
![Very long image alt text describing an entire screenshot showcase banner while loading](https://example.invalid/banner.png)\n\n\
<iframe src=\"https://www.youtube.com/embed/dQw4w9WgXcQ\" title=\"Extremely Long Showcase Video Title That Exceeds The Details Pane Width Easily\"></iframe>".into(),
                    website_url: Some("https://modrinth.com/mod/mod-wide".into()),
                    issues_url: Some("https://github.com/ExampleOrgLongName/ExampleRepoLongName/issues/very/long/path".into()),
                    wiki_url: None,
                    source_url: None,
                    discord_url: None,
                    donations: Vec::new(),
                    archived: false,
                }),
            ),
            &ctx,
            &tx,
        );
        let (out_r1, r_r1) = render(&mut browser, vec![]);
        assert_stable(&out_r1, r_r1, "wide ready frame 1");
        let (out_r2, r_r2) = render(&mut browser, vec![]);
        assert_stable(&out_r2, r_r2, "wide ready frame 2");

        // 3. Switch to "Simple Mod" while wide content was displayed -> loading -> ready
        let simple_pos = test_find_text_rect(&out_r2, "Simple Mod").unwrap().center();
        let (out_sd, r_sd) = render(&mut browser, vec![egui::Event::PointerMoved(simple_pos), click(simple_pos, true)]);
        assert_stable(&out_sd, r_sd, "click down simple");
        let (out_su, r_su) = render(&mut browser, vec![click(simple_pos, false)]);
        assert_stable(&out_su, r_su, "simple loading frame 1");
        let (out_sl, r_sl) = render(&mut browser, vec![]);
        assert_stable(&out_sl, r_sl, "simple loading frame 2");

        let (s_det_id, s_ver_id) = {
            let sel = browser.selection.as_ref().expect("simple mod selected");
            match (&sel.details, &sel.versions) {
                (Request::Loading(d), Request::Loading(v)) => (*d, *v),
                _ => panic!("expected loading details and versions for simple mod"),
            }
        };
        let _ = browser.receive(
            ResourceBrowserEvent::Versions(s_ver_id, ProviderTab::Modrinth, "mod-simple".into(), Ok(Vec::new())),
            &ctx,
            &tx,
        );
        let _ = browser.receive(
            ResourceBrowserEvent::Details(
                s_det_id,
                ProviderTab::Modrinth,
                "mod-simple".into(),
                Ok(UnifiedDetails {
                    title: "Simple Mod".into(),
                    authors: vec![("tester".into(), None)],
                    body: "Clean plain text mod description.".into(),
                    website_url: Some("https://modrinth.com/mod/mod-simple".into()),
                    issues_url: None,
                    wiki_url: None,
                    source_url: None,
                    discord_url: None,
                    donations: Vec::new(),
                    archived: false,
                }),
            ),
            &ctx,
            &tx,
        );
        let (out_sr1, r_sr1) = render(&mut browser, vec![]);
        assert_stable(&out_sr1, r_sr1, "simple ready frame 1");
        let (out_sr2, r_sr2) = render(&mut browser, vec![]);
        assert_stable(&out_sr2, r_sr2, "simple ready frame 2");
    }

    #[test]
    fn details_variants_and_change_version_never_shift_modal_or_controls() {
        let root = tempfile::tempdir().unwrap();
        let (tx, _rx) = mpsc::channel();

        let make_browser = |kind: ResourceKind| {
            let mut browser = ResourceBrowserModal::new_download(
                kind,
                root.path().join("mods"),
                "1.21.1".into(),
                vec!["fabric".into()],
                HashSet::new(),
                false,
                None,
            );
            browser.search_request = Request::Ready(());
            browser.submitted_query = Some(String::new());
            browser.projects = vec![UnifiedProject {
                provider: ProviderTab::Modrinth,
                id: "mod-a".into(),
                slug: "mod-a".into(),
                title: "Mod A".into(),
                description: "Short summary".into(),
                author: "tester".into(),
                icon_url: None,
                website_url: Some("https://modrinth.com/mod/mod-a".into()),
            }];
            browser
        };

        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(1000.0, 700.0));
        let default_details = |body: &str| UnifiedDetails {
            title: "Mod A".into(),
            authors: vec![("tester".into(), None)],
            body: body.into(),
            website_url: None,
            issues_url: None,
            wiki_url: None,
            source_url: None,
            discord_url: None,
            donations: Vec::new(),
            archived: false,
        };

        type LayoutScenario<'a> = (&'a str, egui::Rect, ResourceKind, Box<dyn FnOnce(&mut ResourceBrowserModal) + 'a>);
        let mut scenarios: Vec<LayoutScenario<'_>> = vec![
            (
                "long_version_name",
                screen,
                ResourceKind::Mods,
                Box::new(|b| {
                    b.selection = Some(ActiveSelection {
                        project: b.projects[0].clone(),
                        details: Request::Ready(default_details("Short")),
                        versions: Request::Ready(vec![UnifiedVersion {
                            id: "v1".into(),
                            project_id: "mod-a".into(),
                            name: "extremely-long-version-name-without-any-spaces-1.2.3+mc1.21.1-fabric-build.999999999999999999999999999999999".into(),
                            version_number: "1.2.3+mc1.21.1-fabric-build.999999999999999999999999999999999".into(),
                            version_type: "Release".into(),
                            game_versions: vec!["1.21.1".into()],
                            loaders: vec!["fabric".into()],
                            changelog: None,
                            filename: "mod.jar".into(),
                            size: 100,
                            download_url: None,
                            browser_download_url: None,
                            sha1: None,
                            sha512: None,
                            md5: None,
                            curseforge_file_id: None,
                            dependencies: Vec::new(),
                        }]),
                        version_index: Some(0),
                    });
                }),
            ),
            (
                "long_issues_url",
                screen,
                ResourceKind::Mods,
                Box::new(|b| {
                    let mut d = default_details("Short");
                    d.issues_url = Some("https://github.com/ExampleOrganizationWithLongName/ExampleRepositoryWithExtremelyLongName/issues/very/long/subpath/that/exceeds/pane".into());
                    b.selection = Some(ActiveSelection {
                        project: b.projects[0].clone(),
                        details: Request::Ready(d),
                        versions: Request::Ready(Vec::new()),
                        version_index: None,
                    });
                }),
            ),
            (
                "markdown_table",
                screen,
                ResourceKind::Mods,
                Box::new(|b| {
                    let d = default_details("| ColumnHeaderOneLong | ColumnHeaderTwoLong | ColumnHeaderThreeLong | ColumnHeaderFourLong | ColumnHeaderFiveLong |\n| --- | --- | --- | --- | --- |\n| LongCellValueOneTwoThree | LongCellValueTwoThreeFour | LongCellValueThreeFourFive | LongCellValueFourFiveSix | LongCellValueFiveSixSeven |");
                    b.selection = Some(ActiveSelection {
                        project: b.projects[0].clone(),
                        details: Request::Ready(d),
                        versions: Request::Ready(Vec::new()),
                        version_index: None,
                    });
                }),
            ),
            (
                "code_block",
                screen,
                ResourceKind::Mods,
                Box::new(|b| {
                    let d = default_details(&format!("```json\n{}\n```", "X".repeat(120)));
                    b.selection = Some(ActiveSelection {
                        project: b.projects[0].clone(),
                        details: Request::Ready(d),
                        versions: Request::Ready(Vec::new()),
                        version_index: None,
                    });
                }),
            ),
            (
                "long_paragraph_url",
                screen,
                ResourceKind::Mods,
                Box::new(|b| {
                    let token = "A".repeat(120);
                    let d = default_details(&format!("- Check [{token}](https://example.invalid/{token})"));
                    b.selection = Some(ActiveSelection {
                        project: b.projects[0].clone(),
                        details: Request::Ready(d),
                        versions: Request::Ready(Vec::new()),
                        version_index: None,
                    });
                }),
            ),
            (
                "list_text_image_text",
                screen,
                ResourceKind::Mods,
                Box::new(|b| {
                    let d = default_details("- First some introductory text on this list item ![badge](https://example.invalid/b.png) and then trailing text after the badge image that keeps going on and on");
                    b.selection = Some(ActiveSelection {
                        project: b.projects[0].clone(),
                        details: Request::Ready(d),
                        versions: Request::Ready(Vec::new()),
                        version_index: None,
                    });
                }),
            ),
            (
                "loading_image_long_alt",
                screen,
                ResourceKind::Mods,
                Box::new(|b| {
                    let d = default_details("![Very long image alt text describing an entire screenshot showcase banner that should never widen the pane while loading](https://example.invalid/banner-never-exists.png)");
                    b.selection = Some(ActiveSelection {
                        project: b.projects[0].clone(),
                        details: Request::Ready(d),
                        versions: Request::Ready(Vec::new()),
                        version_index: None,
                    });
                }),
            ),
            (
                "video_long_title",
                screen,
                ResourceKind::Mods,
                Box::new(|b| {
                    let d = default_details("<iframe src=\"https://www.youtube.com/embed/dQw4w9WgXcQ\" title=\"Extremely Long Showcase Video Title That Exceeds The Details Pane Width Easily Without Wrapping\"></iframe>");
                    b.selection = Some(ActiveSelection {
                        project: b.projects[0].clone(),
                        details: Request::Ready(d),
                        versions: Request::Ready(Vec::new()),
                        version_index: None,
                    });
                }),
            ),
            (
                "failed_image_long_alt",
                screen,
                ResourceKind::Mods,
                Box::new(|b| {
                    let d = default_details("![Very long image alt text describing an entire screenshot showcase banner that failed to load](not-a-valid-scheme://example.invalid/banner.png)");
                    b.selection = Some(ActiveSelection {
                        project: b.projects[0].clone(),
                        details: Request::Ready(d),
                        versions: Request::Ready(Vec::new()),
                        version_index: None,
                    });
                }),
            ),
            (
                "filter_long_category",
                screen,
                ResourceKind::Mods,
                Box::new(|b| {
                    b.filters_open = true;
                    b.mr_categories = Request::Ready(vec![(
                        "long-cat".into(),
                        "Extremely Long Mod Category Name That Exceeds Filter Panel Width".into(),
                    )]);
                }),
            ),
            (
                "narrow_viewport_long_button_and_version",
                egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(800.0, 520.0)),
                ResourceKind::ResourcePacks,
                Box::new(|b| {
                    let ver = UnifiedVersion {
                        id: "rp-v1".into(),
                        project_id: "mod-a".into(),
                        name: "extremely-long-resource-pack-version-name-for-narrow-viewport-testing".into(),
                        version_number: "1.0.0-extremely-long-resource-pack-version-name".into(),
                        version_type: "Release".into(),
                        game_versions: vec!["1.21.1".into()],
                        loaders: Vec::new(),
                        changelog: None,
                        filename: "pack.zip".into(),
                        size: 100,
                        download_url: Some("https://cdn.modrinth.com/pack.zip".into()),
                        browser_download_url: None,
                        sha1: None,
                        sha512: None,
                        md5: None,
                        curseforge_file_id: None,
                        dependencies: Vec::new(),
                    };
                    b.selected_downloads.push(SelectedDownload {
                        provider: ProviderTab::Modrinth,
                        project: b.projects[0].clone(),
                        version: ver.clone(),
                        target_folder: root.path().join("resourcepacks"),
                        kind: ResourceKind::ResourcePacks,
                        enabled: true,
                    });
                    b.selection = Some(ActiveSelection {
                        project: b.projects[0].clone(),
                        details: Request::Ready(default_details("Short")),
                        versions: Request::Ready(vec![ver]),
                        version_index: Some(0),
                    });
                }),
            ),
        ];

        let mut shifted = Vec::new();
        for (name, vp, kind, setup) in scenarios.drain(..) {
            let ctx_s = Context::default();
            ctx_s.all_styles_mut(|s| s.animation_time = 0.0);
            let mut art_s = super::super::Artwork::new(&ctx_s);
            let mut b = make_browser(kind);
            let mut out0 = None;
            for _ in 0..2 {
                out0 = Some(ctx_s.run(
                    egui::RawInput {
                        screen_rect: Some(vp),
                        ..Default::default()
                    },
                    |ctx| {
                        let _ = b.show(ctx, &tx, &mut art_s, root.path(), false);
                    },
                ));
            }
            let r0 = egui::AreaState::load(&ctx_s, Id::new("resource_download_modal")).unwrap().rect();
            let ver_lbl_0 = test_find_text_rect(out0.as_ref().unwrap(), "Version selected:");
            setup(&mut b);
            for frame_idx in 0..3 {
                let out_n = ctx_s.run(
                    egui::RawInput {
                        screen_rect: Some(vp),
                        ..Default::default()
                    },
                    |ctx| {
                        let _ = b.show(ctx, &tx, &mut art_s, root.path(), false);
                    },
                );
                let r_n = egui::AreaState::load(&ctx_s, Id::new("resource_download_modal")).unwrap().rect();
                if (r_n.width() - r0.width()).abs() > 0.5 || (r_n.height() - r0.height()).abs() > 0.5 {
                    shifted.push(format!("{name} frame {frame_idx}: {r0:?} -> {r_n:?}"));
                }
                if let (Some(v0), Some(vn)) = (ver_lbl_0, test_find_text_rect(&out_n, "Version selected:"))
                    && (vn.min.x - v0.min.x).abs() > 0.5
                {
                    shifted.push(format!(
                        "{name} frame {frame_idx} Version selected label shifted x: {} -> {}",
                        v0.min.x, vn.min.x
                    ));
                }
            }
        }
        assert!(shifted.is_empty(), "{}", shifted.join("\n"));

        // Verify change-version mode also keeps modal size fixed when long version/details load.
        let ctx_c = Context::default();
        ctx_c.all_styles_mut(|s| s.animation_time = 0.0);
        let mut art_c = super::super::Artwork::new(&ctx_c);
        let mut ch_browser = ResourceBrowserModal::new_download(
            ResourceKind::Mods,
            root.path().join("mods"),
            "1.21.1".into(),
            vec!["fabric".into()],
            HashSet::new(),
            false,
            None,
        );
        ch_browser.changing = Some(ChangingResource {
            old_path: root.path().join("mods").join("old.jar"),
            name: "Mod Change".into(),
            slug: "mod-c".into(),
            provider: ProviderTab::Modrinth,
            project_id: "mod-c".into(),
            installed_version_id: None,
            installed_sha512: None,
            enabled: true,
        });
        ch_browser.selection = Some(ActiveSelection {
            project: UnifiedProject {
                provider: ProviderTab::Modrinth,
                id: "mod-c".into(),
                slug: "mod-c".into(),
                title: "Mod Change".into(),
                description: "Loading summary".into(),
                author: "tester".into(),
                icon_url: None,
                website_url: None,
            },
            details: Request::Loading(999),
            versions: Request::Loading(998),
            version_index: None,
        });
        let mut ch_rects = Vec::new();
        for _ in 0..2 {
            let _ = ctx_c.run(
                egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ctx| {
                    let _ = ch_browser.show(ctx, &tx, &mut art_c, root.path(), false);
                },
            );
            ch_rects.push(egui::AreaState::load(&ctx_c, Id::new("resource_download_modal")).unwrap().rect());
        }
        let ch_base = ch_rects[1];
        if let Some(sel) = &mut ch_browser.selection {
            sel.details = Request::Ready(default_details(
                "| H1Long | H2Long | H3Long | H4Long | H5Long |\n| --- | --- | --- | --- | --- |\n| C1Long | C2Long | C3Long | C4Long | C5Long |\n\n![Extremely long loading banner alt text](https://example.invalid/ch-banner.png)",
            ));
            sel.versions = Request::Ready(vec![UnifiedVersion {
                id: "vc1".into(),
                project_id: "mod-c".into(),
                name: "super-long-change-version-string-without-spaces-1.2.3+mc1.21.1-fabric".into(),
                version_number: "1.2.3+mc1.21.1-fabric-super-long-tag".into(),
                version_type: "Release".into(),
                game_versions: vec!["1.21.1".into()],
                loaders: vec!["fabric".into()],
                changelog: None,
                filename: "mod-c.jar".into(),
                size: 100,
                download_url: Some("https://cdn.modrinth.com/mod-c.jar".into()),
                browser_download_url: None,
                sha1: None,
                sha512: None,
                md5: None,
                curseforge_file_id: None,
                dependencies: Vec::new(),
            }]);
            sel.version_index = Some(0);
        }
        for step in 0..3 {
            let _ = ctx_c.run(
                egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ctx| {
                    let _ = ch_browser.show(ctx, &tx, &mut art_c, root.path(), false);
                },
            );
            let r = egui::AreaState::load(&ctx_c, Id::new("resource_download_modal")).unwrap().rect();
            assert!(
                (r.width() - ch_base.width()).abs() <= 0.5 && (r.height() - ch_base.height()).abs() <= 0.5,
                "change-version modal shifted at step {step}: expected {ch_base:?}, got {r:?}"
            );
        }
    }

    #[test]
    fn change_version_filters_keep_selection_when_escaping_version_popup() {
        let root = tempfile::tempdir().unwrap();
        let ctx = Context::default();
        ctx.all_styles_mut(|s| s.animation_time = 0.0);
        let mut artwork = super::super::Artwork::new(&ctx);
        let (tx, _rx) = mpsc::channel();
        let mut b = ResourceBrowserModal::new_download(
            ResourceKind::Mods, root.path().join("mods"), "1.21.1".into(), vec!["fabric".into()],
            HashSet::new(), false, None,
        );
        let sample = test_modrinth_selected("sodium", "Sodium", "test.jar", String::new(), &[], PathBuf::new());
        b.changing = Some(ChangingResource {
            old_path: root.path().join("sodium.jar"), name: "Sodium".into(), slug: "sodium".into(),
            provider: ProviderTab::Modrinth, project_id: "sodium".into(), installed_version_id: None,
            installed_sha512: None, enabled: true,
        });
        b.selection = Some(ActiveSelection {
            project: sample.project, details: Request::Idle,
            versions: Request::Ready(vec![sample.version]), version_index: Some(0),
        });
        b.mc_version_catalog = Request::Ready(vec![("1.21.1".into(), true), ("24w42a".into(), false)]);
        b.filters.mc_versions = vec!["1.21.1".into(), "24w42a".into()];
        let mut frame = |events| {
            ctx.run(egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(1140.0, 830.0))),
                events,
                ..Default::default()
            }, |ctx| {
                assert!(matches!(b.show(ctx, &tx, &mut artwork, root.path(), false), BrowserAction::KeepOpen));
            })
        };
        frame(vec![]);
        let mut out = frame(vec![]);
        for label in ["Filter options", "Show all versions", "1.21.1, 24w42a"] {
            let pos = test_find_text_rect(&out, label).unwrap_or_else(|| panic!("missing {label}")).center();
            for pressed in [true, false] {
                frame(vec![egui::Event::PointerMoved(pos), egui::Event::PointerButton {
                    pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE,
                }]);
            }
            out = frame(vec![]);
        }
        assert!(test_find_text_rect(&out, "24w42a").is_some());
        assert!(ctx.memory(|m| m.any_popup_open()));
        frame(vec![egui::Event::Key {
            key: egui::Key::Escape, physical_key: None, pressed: true, repeat: false,
            modifiers: egui::Modifiers::NONE,
        }]);
        assert!(!ctx.memory(|m| m.any_popup_open()));
        assert!(b.filters_open && b.show_all_mc_versions);
        assert_eq!(b.filters.mc_versions, ["1.21.1", "24w42a"]);
        assert_eq!(b.current_selected_version().unwrap().1.id, "ver-sodium");
    }

    #[test]
    fn resource_pages_restore_projects_filters_details_and_versions() {
        let ctx = Context::default();
        let (tx, _rx) = mpsc::channel();
        let mut b = ResourceBrowserModal::new_download(ResourceKind::Mods, PathBuf::new(),
            "1.21.1".into(), vec!["fabric".into()], HashSet::new(), false, None);
        let sample = test_modrinth_selected("sodium", "Sodium", "test.jar", String::new(), &[], PathBuf::new());
        let project = sample.project;
        let latest = sample.version;
        let mut older = latest.clone();
        older.id = "0.8.14".into();
        older.name = "Sodium 0.8.14".into();
        older.version_number = "internal-build".into();
        assert_eq!(older.display_label(false, false), "Sodium 0.8.14 [Release]");
        assert_eq!(resource_sort_label(PackSort::Downloads.label()), "Sort by Downloads");
        assert_eq!(resource_sort_label(FlameSort::Downloads.label()), "Sort by Downloads");
        b.search_query = "sodium".into();
        b.submitted_query = Some(b.search_query.clone());
        b.projects.push(project.clone());
        b.filters_open = true;
        b.filters.hide_installed = true;
        b.filters.mc_versions.push("1.21.2".into());
        b.selection = Some(ActiveSelection {
            project: project.clone(), details: Request::Loading(417),
            versions: Request::Ready(vec![latest.clone(), older.clone()]), version_index: Some(1),
        });
        b.switch_provider(ProviderTab::CurseForge);
        assert!(b.projects.is_empty() && b.selection.is_none());
        assert!(!b.filters_open && !b.filters.hide_installed);
        assert_eq!(b.search_query, "sodium");
        let details = UnifiedDetails {
            title: "Sodium".into(), body: "Renderer".into(), authors: vec![], website_url: None,
            wiki_url: None, issues_url: None, source_url: None, discord_url: None, donations: vec![], archived: false,
        };
        b.receive(ResourceBrowserEvent::Details(417, ProviderTab::Modrinth, "sodium".into(), Ok(details)), &ctx, &tx);
        assert_eq!(b.active_provider, ProviderTab::CurseForge);
        assert!(b.selection.is_none());
        b.switch_provider(ProviderTab::Modrinth);
        assert_eq!(b.projects[0].id, "sodium");
        assert_eq!(b.selection.as_ref().unwrap().details.ready().unwrap().body, "Renderer");
        assert_eq!(b.current_selected_version().unwrap().1.id, older.id);
        assert!(b.filters_open && b.filters.hide_installed);
        assert_eq!(b.filters.mc_versions.len(), 2);
        b.toggle_current_selection();
        assert_eq!(b.selected_downloads[0].version.id, older.id);
        b.toggle_current_selection();
        b.handle_project_toggle(&ctx, &tx, project.clone());
        assert_eq!(b.selected_downloads[0].version.id, latest.id);
        b.switch_provider(ProviderTab::CurseForge);
        b.switch_provider(ProviderTab::Modrinth);
        assert_eq!(b.selected_downloads[0].version.id, latest.id);
        b.handle_project_toggle(&ctx, &tx, project);
        assert!(b.selected_downloads.is_empty());
    }

    #[test]
    fn release_filters_reset_stale_selection_and_recover_after_no_matches() {
        let ctx = Context::default();
        let (tx, _rx) = mpsc::channel();
        let mut b = ResourceBrowserModal::new_download(ResourceKind::Mods, PathBuf::new(),
            "1.21.1".into(), vec!["fabric".into()], HashSet::new(), false, None);
        let sample = test_modrinth_selected("sodium", "Sodium", "test.jar", String::new(), &[], PathBuf::new());
        let versions = ["Release", "Beta", "Alpha"].map(|kind| UnifiedVersion {
            version_type: kind.into(), id: kind.into(), ..sample.version.clone()
        });
        for (request, kind) in ["Release", "Beta", "Unknown", "Alpha", "Unknown", ""].into_iter().enumerate() {
            let old = b.filters.clone();
            b.filters.release_types = if kind.is_empty() { Vec::new() } else { vec![kind.into()] };
            b.apply_local_filter_change(&old);
            assert!(b.selection.is_none() && b.pending_toggle.is_none());
            b.selection = Some(ActiveSelection {
                project: sample.project.clone(), details: Request::Idle,
                versions: Request::Loading(request as u64), version_index: None,
            });
            b.receive(ResourceBrowserEvent::Versions(request as u64, ProviderTab::Modrinth,
                "sodium".into(), Ok(versions.to_vec())), &ctx, &tx);
            let expected = match kind { "Unknown" => None, "" => Some("Release"), _ => Some(kind) };
            assert_eq!(b.current_selected_version().map(|(_, v)| v.id.as_str()), expected);
        }
    }

    #[test]
    fn stale_search_response_does_not_overwrite_newer_search_projects() {
        let root = tempfile::tempdir().unwrap();
        let ctx = Context::default();
        let (tx, _rx) = mpsc::channel();
        let mut browser = ResourceBrowserModal::new_download(
            ResourceKind::Mods,
            root.path().join("mods"),
            "1.21.1".into(),
            vec!["fabric".into()],
            HashSet::new(),
            false,
            None,
        );
        browser.active_provider = ProviderTab::Modrinth;
        browser.submitted_query = Some("sodium".into());
        browser.search_request = Request::Loading(2);

        let project = |id: &str, title: &str| UnifiedProject {
            provider: ProviderTab::Modrinth,
            id: id.into(),
            slug: id.into(),
            title: title.into(),
            description: "desc".into(),
            author: "tester".into(),
            icon_url: None,
            website_url: Some(format!("https://modrinth.com/mod/{id}")),
        };

        let _ = browser.receive(
            ResourceBrowserEvent::Search(
                1,
                ProviderTab::Modrinth,
                Ok(UnifiedSearchPage {
                    projects: vec![project("stale-mod", "Stale Mod")],
                    sides: vec![(Some("required".into()), Some("optional".into()))],
                    next_offset: Some(25),
                    total: 50,
                    direct_match: true,
                }),
            ),
            &ctx,
            &tx,
        );
        assert!(
            browser.projects.is_empty(),
            "stale search response must not populate current projects list"
        );
        assert!(browser.next_offset.is_none());
        assert!(browser.selection.is_none());
        assert!(matches!(browser.search_request, Request::Loading(2)));

        let _ = browser.receive(
            ResourceBrowserEvent::Search(
                2,
                ProviderTab::Modrinth,
                Ok(UnifiedSearchPage {
                    projects: vec![project("fresh-mod", "Fresh Mod")],
                    sides: vec![(None, None)],
                    next_offset: None,
                    total: 1,
                    direct_match: false,
                }),
            ),
            &ctx,
            &tx,
        );
        assert_eq!(browser.projects.len(), 1);
        assert_eq!(browser.projects[0].id, "fresh-mod");
        assert!(matches!(browser.search_request, Request::Ready(())));
    }

    #[test]
    fn replace_and_update_preserve_existing_resource_when_download_fails() {
        let root = tempfile::tempdir().unwrap();
        let mods_dir = root.path().join("mods");
        fs::create_dir_all(mods_dir.join(".index")).unwrap();
        let existing_path = mods_dir.join("existing-mod.jar");
        let update_path = mods_dir.join("update-mod.jar");
        fs::write(&existing_path, b"original-replace-bytes").unwrap();
        fs::write(&update_path, b"original-update-bytes").unwrap();
        fs::write(mods_dir.join(".index").join("old-slug.pw.toml"), "filename = \"existing-mod.jar\"\n").unwrap();

        let failing_version = UnifiedVersion {
            id: "v-fail".into(),
            project_id: "mod-fail".into(),
            name: "2.0.0".into(),
            version_number: "2.0.0".into(),
            version_type: "release".into(),
            game_versions: vec!["1.21.1".into()],
            loaders: vec!["fabric".into()],
            changelog: None,
            filename: "new-mod.jar".into(),
            size: 128,
            download_url: Some("https://invalid.example.invalid/new-mod.jar".into()),
            browser_download_url: None,
            sha1: None,
            sha512: Some("0".repeat(128)),
            md5: None,
            curseforge_file_id: None,
            dependencies: Vec::new(),
        };

        let ctx = Context::default();
        let (tx, rx) = mpsc::channel();
        spawn_replace_single_resource(
            &ctx,
            &tx,
            10,
            mods_dir.clone(),
            ResourceKind::Mods,
            existing_path.clone(),
            true,
            ProviderTab::Modrinth,
            "Existing Mod".into(),
            "old-slug".into(),
            failing_version.clone(),
            None,
        );
        let replace_event = rx.recv_timeout(Duration::from_secs(5)).expect("replace finished");
        match replace_event {
            super::super::Event::ResourceBrowser(ResourceBrowserEvent::DownloadFinished(10, res)) => {
                assert!(res.is_err(), "replace with untrusted URL must fail");
            }
            _ => panic!("unexpected event from spawn_replace_single_resource"),
        }
        assert_eq!(
            fs::read(&existing_path).ok().as_deref(),
            Some(b"original-replace-bytes".as_slice()),
            "failed version replacement must preserve existing resource file"
        );
        assert!(mods_dir.join(".index").join("old-slug.pw.toml").is_file());

        spawn_apply_updates(
            &ctx,
            &tx,
            vec![PendingResourceUpdate {
                name: "Update Mod".into(),
                old_path: update_path.clone(),
                enabled: true,
                provider: ProviderTab::Modrinth,
                old_version: "1.0.0".into(),
                new_version: failing_version,
                slug: "update-mod".into(),
                required_by: Vec::new(),
                maybe_installed: false,
                checked: true,
                target_folder: mods_dir.clone(),
            }],
            None,
        );
        let update_event = rx.recv_timeout(Duration::from_secs(5)).expect("update finished");
        match update_event {
            super::super::Event::ResourceUpdateApplied(res) => {
                assert!(res.is_err(), "update with untrusted URL must fail");
            }
            _ => panic!("unexpected event from spawn_apply_updates"),
        }
        assert_eq!(
            fs::read(&update_path).ok().as_deref(),
            Some(b"original-update-bytes".as_slice()),
            "failed resource update must preserve existing resource file"
        );

        // Successful commit removes old resource and stale slug metadata, and write failure rolls back.
        let staged_tmp = tempfile::tempfile().unwrap();
        {
            use std::io::Write;
            let mut file = staged_tmp.try_clone().unwrap();
            file.write_all(b"new-mod-bytes").unwrap();
            file.seek(SeekFrom::Start(0)).unwrap();
        }
        let good_ver = UnifiedVersion {
            id: "v2".into(),
            project_id: "mod-good".into(),
            name: "2.0.0".into(),
            version_number: "2.0.0".into(),
            version_type: "release".into(),
            game_versions: vec!["1.21.1".into()],
            loaders: vec!["fabric".into()],
            changelog: None,
            filename: "new-mod.jar".into(),
            size: 13,
            download_url: Some("https://cdn.modrinth.com/new-mod.jar".into()),
            browser_download_url: None,
            sha1: None,
            sha512: None,
            md5: None,
            curseforge_file_id: None,
            dependencies: Vec::new(),
        };
        commit_downloaded_version(
            &mods_dir,
            staged_tmp,
            "new-mod.jar",
            ProviderTab::Modrinth,
            "Existing Mod",
            "new-slug",
            &good_ver,
            true,
            Some(&existing_path),
            Some("old-slug"),
        )
        .unwrap();
        assert!(!existing_path.exists(), "old jar must be removed after successful replacement");
        assert!(!mods_dir.join(".index").join("old-slug.pw.toml").exists(), "stale slug metadata must be removed");
        assert_eq!(fs::read(mods_dir.join("new-mod.jar")).unwrap(), b"new-mod-bytes");
        assert!(mods_dir.join(".index").join("new-slug.pw.toml").is_file());

        let rollback_tmp = tempfile::tempfile().unwrap();
        let bad_meta_commit = commit_downloaded_version(
            &mods_dir,
            rollback_tmp,
            "broken.jar",
            ProviderTab::Modrinth,
            "Broken Mod",
            "invalid/slug",
            &good_ver,
            true,
            Some(&mods_dir.join("new-mod.jar")),
            Some("new-slug"),
        );
        assert!(bad_meta_commit.is_err());
        assert_eq!(
            fs::read(mods_dir.join("new-mod.jar")).ok().as_deref(),
            Some(b"new-mod-bytes".as_slice()),
            "commit failure must roll back previous file"
        );
        assert!(!mods_dir.join("broken.jar").exists());

        // Reinstall stays disabled when there is no third-party download URL.
        ctx.all_styles_mut(|s| s.animation_time = 0.0);
        let mut artwork = super::super::Artwork::new(&ctx);
        let mut ch_browser = ResourceBrowserModal::new_download(
            ResourceKind::Mods,
            mods_dir,
            "1.21.1".into(),
            vec!["fabric".into()],
            HashSet::new(),
            false,
            None,
        );
        ch_browser.changing = Some(ChangingResource {
            old_path: update_path.clone(),
            name: "Existing Mod".into(),
            slug: "update-mod".into(),
            provider: ProviderTab::CurseForge,
            project_id: "9001".into(),
            installed_version_id: None,
            installed_sha512: None,
            enabled: true,
        });
        ch_browser.selection = Some(ActiveSelection {
            project: UnifiedProject {
                provider: ProviderTab::CurseForge,
                id: "9001".into(),
                slug: "existing-mod".into(),
                title: "Existing Mod".into(),
                description: "desc".into(),
                author: "tester".into(),
                icon_url: None,
                website_url: None,
            },
            details: Request::Ready(UnifiedDetails {
                title: "Existing Mod".into(),
                authors: Vec::new(),
                body: "desc".into(),
                website_url: None,
                issues_url: None,
                wiki_url: None,
                source_url: None,
                discord_url: None,
                donations: Vec::new(),
                archived: false,
            }),
            versions: Request::Ready(vec![UnifiedVersion {
                id: "200".into(),
                project_id: "9001".into(),
                name: "2.0.0".into(),
                version_number: "2.0.0".into(),
                version_type: "Release".into(),
                game_versions: vec!["1.21.1".into()],
                loaders: vec!["fabric".into()],
                changelog: None,
                filename: "existing-2.0.0.jar".into(),
                size: 128,
                download_url: None,
                browser_download_url: Some("https://www.curseforge.com/minecraft/mc-mods/existing/files/200".into()),
                sha1: None,
                sha512: None,
                md5: None,
                curseforge_file_id: Some(200),
                dependencies: Vec::new(),
            }]),
            version_index: Some(0),
        });
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(1000.0, 700.0));
        let mut out = egui::FullOutput::default();
        for _ in 0..2 {
            out = ctx.run(
                egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ctx| {
                    let _ = ch_browser.show(ctx, &tx, &mut artwork, root.path(), false);
                },
            );
        }
        let btn_center = test_find_text_rect(&out, "Reinstall")
            .expect("Reinstall button")
            .center();
        assert!(test_find_text_rect(&out, "Open manual download page").is_some());
        for pressed in [true, false] {
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(screen),
                    events: vec![
                        egui::Event::PointerMoved(btn_center),
                        egui::Event::PointerButton {
                            pos: btn_center,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: egui::Modifiers::NONE,
                        },
                    ],
                    ..Default::default()
                },
                |ctx| {
                    let _ = ch_browser.show(ctx, &tx, &mut artwork, root.path(), false);
                },
            );
        }
        assert!(
            !ch_browser.downloading,
            "Reinstall must remain disabled when download_url is unavailable"
        );
        let mut reinstall_shortcut = |browser: &mut ResourceBrowserModal| {
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(screen),
                    events: vec![egui::Event::Key {
                        key: egui::Key::Enter,
                        physical_key: None,
                        pressed: true,
                        repeat: false,
                        modifiers: egui::Modifiers::COMMAND,
                    }],
                    ..Default::default()
                },
                |ctx| { let _ = browser.show(ctx, &tx, &mut artwork, root.path(), false); },
            );
        };
        reinstall_shortcut(&mut ch_browser);
        assert!(!ch_browser.downloading, "Ctrl+Return must also respect the manual-download gate");
        let mut versions = ch_browser.selection.as_ref().unwrap().versions.ready().unwrap().clone();
        versions[0].download_url = Some("invalid fixture URL".into());
        ch_browser.selection.as_mut().unwrap().versions = Request::Ready(versions);
        reinstall_shortcut(&mut ch_browser);
        assert!(ch_browser.downloading, "Ctrl+Return must start an available reinstall");
        assert!(update_path.exists());
    }

    #[test]
    fn curseforge_update_checks_loader_hash_dependencies_and_changelog() {
        use std::io::{BufRead, BufReader, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            for _ in 0..8 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut request_line = String::new();
                let _ = reader.read_line(&mut request_line);
                let mut line = String::new();
                while reader.read_line(&mut line).unwrap_or(0) > 0 {
                    if line == "\r\n" || line == "\n" {
                        break;
                    }
                    line.clear();
                }
                let is_dependency = request_line.contains("/mods/9002");
                let body = if request_line.contains("/files/10/changelog") {
                    serde_json::json!({"data": "<p>Fixed a client crash.</p>"})
                } else if is_dependency && request_line.contains("/files") {
                    serde_json::json!({
                        "data": [{
                            "id": 20, "modId": 9002, "displayName": "Required library",
                            "fileName": "library.jar", "releaseType": 1,
                            "fileLength": 100, "gameVersions": ["1.21.1", "Fabric"]
                        }],
                        "pagination": {"totalCount": 1}
                    })
                } else if request_line.contains("/files") {
                    serde_json::json!({
                        "data": [
                            {
                                "id": 11,
                                "modId": 9001,
                                "displayName": "cf-mod-2.0.0-forge.jar",
                                "fileName": "cf-mod-2.0.0-forge.jar",
                                "releaseType": 1,
                                "fileDate": "2026-02-01T00:00:00Z",
                                "fileLength": 200,
                                "downloadUrl": "https://edge.forgecdn.net/files/0/11/cf-mod-2.0.0-forge.jar",
                                "hashes": [{"value": "ffeeddccbbaa", "algo": 1}],
                                "gameVersions": ["1.21.1", "Forge"]
                            },
                            {
                                "id": 10,
                                "modId": 9001,
                                "displayName": "cf-mod-1.0.0-fabric.jar",
                                "fileName": "cf-mod-1.0.0-fabric.jar",
                                "releaseType": 1,
                                "fileDate": "2026-01-01T00:00:00Z",
                                "fileLength": 150,
                                "downloadUrl": "https://edge.forgecdn.net/files/0/10/cf-mod-1.0.0-fabric.jar",
                                "hashes": [{"value": "aabbccddeeff", "algo": 1}],
                                "gameVersions": ["1.21.1", "Fabric"],
                                "dependencies": [
                                    {"modId": 9101, "relationType": 1},
                                    {"modId": 9102, "relationType": 2},
                                    {"modId": 9002, "relationType": 3},
                                    {"modId": 9104, "relationType": 4},
                                    {"modId": 9105, "relationType": 5},
                                    {"modId": 9106, "relationType": 6},
                                    {"modId": 9107, "relationType": 7}
                                ]
                            }
                        ],
                        "pagination": {"totalCount": 2}
                    })
                } else {
                    serde_json::json!({
                        "data": {
                            "id": if is_dependency { 9002 } else { 9001 },
                            "name": if is_dependency { "Required library" } else { "CF Mod" },
                            "slug": if is_dependency { "library" } else { "cf-mod" },
                            "summary": "CF mod",
                            "classId": 6,
                            "authors": [],
                            "categories": [],
                            "links": {},
                            "latestFilesIndexes": []
                        }
                    })
                };
                let body_str = body.to_string();
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body_str.len(),
                    body_str
                );
                let _ = stream.write_all(resp.as_bytes());
            }
        });

        let client = CurseForgeClient::with_builder(
            "test-key",
            &format!("http://{addr}"),
            reqwest::blocking::Client::builder(),
        )
        .unwrap();
        let temp = tempfile::tempdir().unwrap();
        let make_entry = |name: &str, provider: &str, pid: &str, vid: &str, loaders: Vec<&str>, hash: &str| ResourceEntry {
            hard_linked: false,
            mod_loader: String::new(),
            path: temp.path().join(format!("{name}.jar")),
            file_name: format!("{name}.jar"),
            internal_id: name.into(),
            name: name.into(),
            version: "1.0.0".into(),
            pack_format: None,
            modified: String::new(),
            modified_epoch: 0,
            size_bytes: 150,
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
                slug: name.into(),
                name: name.into(),
                filename: format!("{name}.jar"),
                side: "both".into(),
                loaders: loaders.into_iter().map(String::from).collect(),
                mc_versions: vec!["1.21.1".into()],
                release_type: "release".into(),
                version_number: "1.0.0".into(),
                dependencies: Vec::new(),
                lock_update: false,
                download_mode: "url".into(),
                download_url: String::new(),
                hash_format: "SHA1".into(),
                hash: hash.into(),
                provider: provider.into(),
                project_id: pid.into(),
                version_id: vid.into(),
            }),
        };
        let dual_loader_mod = make_entry(
            "dual-lib",
            "curseforge",
            "",
            "",
            vec!["fabric", "forge", "neoforge"],
            "112233",
        );
        let cf_mod = make_entry(
            "cf-mod",
            "curseforge",
            "9001",
            "999",
            vec!["fabric"],
            "AABBCCDDEEFF",
        );

        let report = check_updates_blocking(
            ResourceKind::Mods,
            temp.path(),
            &[dual_loader_mod, cf_mod.clone()],
            &[],
            true,
            "1.21.1",
            &["fabric".into()],
            UpdateChannel::AllReleases,
            false,
            Some(&client),
        );
        assert!(
            report.updates.is_empty(),
            "Fabric instance must not get Forge updates or fail uppercase SHA-1 match, got: {:?}",
            report.updates
        );

        let mut cf_mod = cf_mod;
        let metadata = cf_mod.meta.as_mut().unwrap();
        metadata.hash = "001122334455".into();
        metadata.dependencies = vec![
            PwTomlDependency { addon_id: "9002".into(), dep_type: "required".into(), version: String::new() },
            PwTomlDependency { addon_id: "9102".into(), dep_type: "optional".into(), version: String::new() },
        ];
        let report = check_updates_blocking(
            ResourceKind::Mods, temp.path(), std::slice::from_ref(&cf_mod),
            std::slice::from_ref(&cf_mod), true, "1.21.1", &["fabric".into()],
            UpdateChannel::AllReleases, true, Some(&client),
        );
        assert!(report.failed_checks.is_empty());
        assert!(report.warnings.is_empty());
        assert_eq!(report.updates.len(), 2);
        let update = &report.updates[0];
        assert_eq!(update.new_version.changelog.as_deref(), Some("<p>Fixed a client crash.</p>"));
        let kinds: Vec<_> = update.new_version.dependencies.iter().map(|dep| dep.dep_type.as_str()).collect();
        assert_eq!(kinds, ["embedded", "optional", "required", "tool", "incompatible", "include", "unknown"]);
        let dependency = &report.updates[1];
        assert_eq!(dependency.provider, ProviderTab::CurseForge);
        assert_eq!(dependency.required_by, ["cf-mod"]);
        assert_eq!(dependency.new_version.project_id, "9002");
        server.join().unwrap();
    }

    #[test]
    fn details_pane_ignores_non_http_external_links() {
        let root = tempfile::tempdir().unwrap();
        let ctx = Context::default();
        ctx.all_styles_mut(|s| s.animation_time = 0.0);
        let mut artwork = super::super::Artwork::new(&ctx);
        let (tx, _rx) = mpsc::channel();

        let mut browser = ResourceBrowserModal::new_download(
            ResourceKind::Mods,
            root.path().join("mods"),
            "1.21.1".into(),
            vec!["fabric".into()],
            HashSet::new(),
            false,
            None,
        );
        browser.search_request = Request::Ready(());
        browser.submitted_query = Some(String::new());
        browser.selection = Some(ActiveSelection {
            project: UnifiedProject {
                provider: ProviderTab::CurseForge,
                id: "9001".into(),
                slug: "unsafe-mod".into(),
                title: "Unsafe Link Mod".into(),
                description: "desc".into(),
                author: "tester".into(),
                icon_url: None,
                website_url: Some("javascript:alert(1)".into()),
            },
            details: Request::Ready(UnifiedDetails {
                title: "Unsafe Link Mod".into(),
                authors: vec![("Unsafe Author".into(), Some("file:///C:/Windows/calc.exe".into()))],
                body: "Body copy".into(),
                website_url: Some("javascript:alert(1)".into()),
                issues_url: Some("file:///C:/Windows/calc.exe".into()),
                wiki_url: None,
                source_url: Some("https://example.com/safe-repo".into()),
                discord_url: None,
                donations: vec![
                    ("Evil Donate".into(), "ms-msdt:payload".into()),
                    ("Safe Kofi".into(), "https://ko-fi.com/safe".into()),
                ],
                archived: false,
            }),
            versions: Request::Ready(Vec::new()),
            version_index: None,
        });

        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(1000.0, 700.0));
        let mut out = egui::FullOutput::default();
        for _ in 0..2 {
            out = ctx.run(
                egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ctx| {
                    let _ = browser.show(ctx, &tx, &mut artwork, root.path(), false);
                },
            );
        }

        let click_at = |browser: &mut ResourceBrowserModal,
                        artwork: &mut super::super::Artwork,
                        pos: egui::Pos2| {
            let mut opened = Vec::new();
            for pressed in [true, false] {
                let res = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(screen),
                        events: vec![
                            egui::Event::PointerMoved(pos),
                            egui::Event::PointerButton {
                                pos,
                                button: egui::PointerButton::Primary,
                                pressed,
                                modifiers: egui::Modifiers::NONE,
                            },
                        ],
                        ..Default::default()
                    },
                    |ctx| {
                        let _ = browser.show(ctx, &tx, artwork, root.path(), false);
                    },
                );
                for cmd in res.platform_output.commands {
                    if let egui::OutputCommand::OpenUrl(open) = cmd {
                        opened.push(open.url);
                    }
                }
            }
            opened
        };

        let find_glyph_center = |needle: &str| -> Option<egui::Pos2> {
            fn visit(shape: &egui::Shape, needle: &str) -> Option<egui::Pos2> {
                match shape {
                    egui::Shape::Text(t) if t.galley.job.text == needle => t
                        .galley
                        .rows
                        .first()
                        .map(|row| row.rect.translate(t.pos.to_vec2()).center()),
                    egui::Shape::Vec(items) => items.iter().find_map(|s| visit(s, needle)),
                    _ => None,
                }
            }
            out.shapes.iter().find_map(|c| visit(&c.shape, needle))
        };

        assert!(
            test_find_text_rect(&out, "file:///C:/Windows/calc.exe").is_none(),
            "non-HTTP external issue URL must be omitted"
        );
        for forbidden_label in ["Unsafe Link Mod", "Unsafe Author", "Evil Donate"] {
            let pos = find_glyph_center(forbidden_label)
                .unwrap_or_else(|| panic!("missing label {forbidden_label}"));
            let hover = ctx.run(
                egui::RawInput {
                    screen_rect: Some(screen),
                    events: vec![egui::Event::PointerMoved(pos)],
                    ..Default::default()
                },
                |ctx| {
                    let _ = browser.show(ctx, &tx, &mut artwork, root.path(), false);
                },
            );
            assert_ne!(
                hover.platform_output.cursor_icon,
                egui::CursorIcon::PointingHand,
                "non-HTTP(S) link label {forbidden_label:?} must not render as clickable hyperlink"
            );
            let opened = click_at(&mut browser, &mut artwork, pos);
            assert!(
                opened.is_empty(),
                "clicking non-HTTP(S) label {forbidden_label:?} must not open URL: {opened:?}"
            );
        }

        for (safe_label, expected_url) in [
            ("Safe Kofi", "https://ko-fi.com/safe"),
            ("Source code", "https://example.com/safe-repo"),
        ] {
            let safe_pos = find_glyph_center(safe_label)
                .unwrap_or_else(|| panic!("missing safe label {safe_label}"));
            let safe_hover = ctx.run(
                egui::RawInput {
                    screen_rect: Some(screen),
                    events: vec![egui::Event::PointerMoved(safe_pos)],
                    ..Default::default()
                },
                |ctx| {
                    let _ = browser.show(ctx, &tx, &mut artwork, root.path(), false);
                },
            );
            assert_eq!(
                safe_hover.platform_output.cursor_icon,
                egui::CursorIcon::PointingHand,
                "safe link {safe_label:?} at {safe_pos:?} should show PointingHand"
            );
            let opened = click_at(&mut browser, &mut artwork, safe_pos);
            assert_eq!(
                opened,
                vec![expected_url.to_owned()],
                "clicking safe link {safe_label:?} at {safe_pos:?} must open {expected_url}"
            );
        }
    }

    #[test]
    fn disabled_resource_browser_ignores_keyboard_shortcuts() {
        let root = tempfile::tempdir().unwrap();
        let ctx = Context::default();
        ctx.all_styles_mut(|s| s.animation_time = 0.0);
        let mut artwork = super::super::Artwork::new(&ctx);
        let (tx, _rx) = mpsc::channel();

        let make_proj = |id: &str, title: &str| UnifiedProject {
            provider: ProviderTab::Modrinth,
            id: id.into(),
            slug: id.into(),
            title: title.into(),
            description: "Test mod".into(),
            author: "tester".into(),
            icon_url: None,
            website_url: None,
        };
        let p1 = make_proj("p1", "Alpha Mod");
        let p2 = make_proj("p2", "Beta Mod");
        let v1 = UnifiedVersion {
            id: "v1".into(),
            project_id: "p1".into(),
            name: "1.0.0".into(),
            version_number: "1.0.0".into(),
            version_type: "release".into(),
            game_versions: vec!["1.21.1".into()],
            loaders: vec!["fabric".into()],
            changelog: None,
            filename: "alpha-1.0.0.jar".into(),
            size: 128,
            download_url: Some("https://example.invalid/alpha.jar".into()),
            browser_download_url: None,
            sha1: None,
            sha512: None,
            md5: None,
            curseforge_file_id: None,
            dependencies: Vec::new(),
        };

        let mut browser = ResourceBrowserModal::new_download(
            ResourceKind::Mods,
            root.path().join("mods"),
            "1.21.1".into(),
            vec!["fabric".into()],
            HashSet::new(),
            false,
            None,
        );
        browser.search_request = Request::Ready(());
        browser.submitted_query = Some(String::new());
        browser.mr_categories = Request::Ready(Vec::new());
        browser.projects = vec![p1.clone(), p2];
        browser.selection = Some(ActiveSelection {
            project: p1.clone(),
            details: Request::Ready(UnifiedDetails {
                title: "Alpha Mod".into(),
                authors: Vec::new(),
                body: "Body".into(),
                website_url: None,
                issues_url: None,
                wiki_url: None,
                source_url: None,
                discord_url: None,
                donations: Vec::new(),
                archived: false,
            }),
            versions: Request::Ready(vec![v1.clone()]),
            version_index: Some(0),
        });
        browser.selected_downloads.push(SelectedDownload {
            provider: ProviderTab::Modrinth,
            project: p1,
            version: v1,
            target_folder: root.path().join("mods"),
            kind: ResourceKind::Mods,
            enabled: true,
        });

        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(1000.0, 700.0));
        let mut run = |browser: &mut ResourceBrowserModal, enabled: bool, events: Vec<egui::Event>| {
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(screen),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    let _ = browser.show_with_enabled(ctx, &tx, &mut artwork, root.path(), true, enabled);
                },
            );
        };
        let key_ev = |key: egui::Key, modifiers: egui::Modifiers| egui::Event::Key {
            key,
            physical_key: Some(key),
            pressed: true,
            repeat: false,
            modifiers,
        };

        run(&mut browser, false, vec![]);
        run(&mut browser, false, vec![]);

        // Disabled browser must ignore ArrowDown, Enter, and Ctrl+Enter.
        run(&mut browser, false, vec![key_ev(egui::Key::ArrowDown, egui::Modifiers::NONE)]);
        assert_eq!(
            browser.selection.as_ref().map(|s| s.project.id.as_str()),
            Some("p1"),
            "ArrowDown must not change selection while disabled"
        );
        run(&mut browser, false, vec![key_ev(egui::Key::Enter, egui::Modifiers::NONE)]);
        assert_eq!(
            browser.selected_downloads.len(),
            1,
            "Enter must not toggle selection while disabled"
        );
        run(&mut browser, false, vec![key_ev(egui::Key::Enter, egui::Modifiers::COMMAND)]);
        assert!(
            matches!(browser.review_state, ReviewModalState::Closed),
            "Ctrl+Enter must not open review modal while disabled"
        );

        // Once re-enabled, ArrowDown and Ctrl+Enter work normally.
        run(&mut browser, true, vec![key_ev(egui::Key::ArrowDown, egui::Modifiers::NONE)]);
        assert_eq!(
            browser.selection.as_ref().map(|s| s.project.id.as_str()),
            Some("p2")
        );
        run(&mut browser, true, vec![key_ev(egui::Key::Enter, egui::Modifiers::COMMAND)]);
        assert!(matches!(browser.review_state, ReviewModalState::Confirming { .. }));
    }

    fn test_sha512_hex(bytes: &[u8]) -> String {
        use sha2::{Digest, Sha512};
        format!("{:x}", Sha512::digest(bytes))
    }

    fn test_modrinth_selected(
        id: &str,
        title: &str,
        filename: &str,
        url: String,
        bytes: &[u8],
        target_folder: PathBuf,
    ) -> SelectedDownload {
        SelectedDownload {
            provider: ProviderTab::Modrinth,
            project: UnifiedProject {
                provider: ProviderTab::Modrinth,
                id: id.into(),
                slug: id.into(),
                title: title.into(),
                description: "Test mod".into(),
                author: "tester".into(),
                icon_url: None,
                website_url: None,
            },
            version: UnifiedVersion {
                id: format!("ver-{id}"),
                project_id: id.into(),
                name: "1.0.0".into(),
                version_number: "1.0.0".into(),
                version_type: "Release".into(),
                game_versions: vec!["1.21.1".into()],
                loaders: vec!["fabric".into()],
                changelog: None,
                filename: filename.into(),
                size: bytes.len() as u64,
                download_url: Some(url),
                browser_download_url: None,
                sha1: None,
                sha512: Some(test_sha512_hex(bytes)),
                md5: None,
                curseforge_file_id: None,
                dependencies: Vec::new(),
            },
            target_folder,
            kind: ResourceKind::Mods,
            enabled: true,
        }
    }

    fn test_has_no_stage_temp_entries(folder: &Path) -> bool {
        fs::read_dir(folder)
            .ok()
            .into_iter()
            .flatten()
            .flatten()
            .all(|entry| {
                let name = entry.file_name().to_string_lossy().into_owned();
                !name.starts_with(".prism-stage-") && !name.starts_with(".tmp")
            })
    }

    #[test]
    #[ignore = "downloads public resources from Modrinth and the configured CurseForge API into a temporary directory"]
    fn live_resource_browser_installs_checked_downloads_from_both_providers() -> Result<()> {
        let root = tempfile::tempdir()?;
        let game_version = "1.21.1";
        let modrinth_project = modrinth::pack_details("sodium")?;
        let modrinth_version = modrinth::pack_versions(&modrinth_project.id, &PackFilters {
            loaders: vec!["fabric".into()], minecraft_versions: vec![game_version.into()],
            ..Default::default()
        })?.into_iter().find(|version| version.version_type == "release")
            .context("No matching Modrinth release")?;
        let curseforge = CurseForgeClient::from_config()?;
        let curseforge_project = curseforge.project(447673)?;
        let curseforge_version = curseforge.project_versions(Some(6), curseforge_project.id, &FlameFilters {
            loaders: vec!["fabric".into()], minecraft_version: Some(game_version.into()),
            release_types: vec!["release".into()], ..Default::default()
        })?.into_iter().find(|version| version.id == 10140842)
            .context("Missing the public Fabric 1.21.1 Sodium Extra fixture")?;
        let mods = root.path().join("mods");
        let items = [
            (UnifiedProject::from_modrinth(modrinth_project, "mod"), UnifiedVersion::from_modrinth(modrinth_version), true),
            (UnifiedProject::from_curseforge(curseforge_project), UnifiedVersion::from_curseforge(curseforge_version), false),
        ].map(|(project, version, enabled)| SelectedDownload {
            provider: project.provider, project, version, target_folder: mods.clone(), kind: ResourceKind::Mods, enabled,
        });
        let (tx, rx) = mpsc::channel();
        let progress = TaskProgress::noop();
        spawn_download_batch_with_progress(
            &Context::default(), &tx, 17, items.to_vec(), game_version.into(), vec!["fabric".into()],
            false, HashSet::new(), Some(Arc::new(curseforge)), Some(progress),
        );
        let event = rx.recv_timeout(Duration::from_secs(90))?;
        let crate::ui::Event::ResourceBrowser(ResourceBrowserEvent::DownloadFinished(request, result)) = event else {
            anyhow::bail!("Unexpected resource browser download event");
        };
        assert_eq!(request, 17);
        let report = result?;
        assert_eq!(report.installed, 2, "{:?}", report.warnings);
        assert!(report.blocked.is_empty());
        for item in items {
            let (filename, expected_id) = (&item.version.filename, &item.version.id);
            let path = if item.enabled { mods.join(filename) } else { mods.join(format!("{filename}.disabled")) };
            assert_eq!(fs::metadata(&path)?.len(), item.version.size);
            if let Some(expected) = &item.version.sha512 {
                assert_eq!(&hash_file_sha512(&path)?, expected);
            }
            let index = fs::read_to_string(mods.join(".index").join(format!("{}.pw.toml", item.project.slug)))?;
            assert!(index.contains(expected_id));
        }
        Ok(())
    }

    #[test]
    fn batch_download_stages_concurrently_commits_verified_and_preserves_failed_on_retry_abort() {
        use crate::system::progress::{RetryDecision, TaskProgress};
        use std::io::{BufRead, BufReader, Write};
        use std::net::TcpListener;

        let mod_a_bytes = b"verified-mod-a-payload";
        let mod_b_bytes = b"missing-mod-b-payload";
        let existing_b_bytes = b"pre-existing-mod-b-untouched";

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            for _ in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut req_line = String::new();
                let _ = reader.read_line(&mut req_line);
                let mut line = String::new();
                while reader.read_line(&mut line).unwrap_or(0) > 0 {
                    if line == "\r\n" || line == "\n" {
                        break;
                    }
                    line.clear();
                }
                if req_line.contains("/mod-a.jar") {
                    let _ = write!(
                        stream,
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        mod_a_bytes.len()
                    );
                    let _ = stream.write_all(mod_a_bytes);
                } else {
                    let _ = stream.write_all(
                        b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    );
                }
            }
        });

        let root = tempfile::tempdir().unwrap();
        let mods_dir = root.path().join("mods");
        fs::create_dir_all(&mods_dir).unwrap();
        fs::write(mods_dir.join("mod-b.jar"), existing_b_bytes).unwrap();

        let items = vec![
            test_modrinth_selected(
                "mod-a",
                "Mod A",
                "mod-a.jar",
                format!("http://{addr}/mod-a.jar"),
                mod_a_bytes,
                mods_dir.clone(),
            ),
            test_modrinth_selected(
                "mod-b",
                "Mod B",
                "mod-b.jar",
                format!("http://{addr}/mod-b.jar"),
                mod_b_bytes,
                mods_dir.clone(),
            ),
        ];

        let progress = TaskProgress::noop();
        progress.set_abortable(true, true);
        let prog_watcher = Arc::clone(&progress);
        let saw_retry = Arc::new(AtomicBool::new(false));
        let saw_retry_w = Arc::clone(&saw_retry);
        let watcher = thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(5);
            while Instant::now() < deadline {
                let snap = prog_watcher.snapshot();
                if snap.retry_prompt.is_some() {
                    saw_retry_w.store(true, std::sync::atomic::Ordering::Release);
                    prog_watcher.resolve_retry(RetryDecision::Abort);
                    return;
                }
                if snap.finished {
                    return;
                }
                thread::sleep(Duration::from_millis(10));
            }
        });

        let ctx = Context::default();
        let (tx, rx) = mpsc::channel();
        spawn_download_batch_with_progress(
            &ctx,
            &tx,
            42,
            items,
            "1.21.1".into(),
            vec!["fabric".into()],
            false,
            HashSet::new(),
            None,
            Some(Arc::clone(&progress)),
        );

        let ev = rx.recv_timeout(Duration::from_secs(5)).expect("batch finished");
        progress.finish();
        watcher.join().unwrap();
        server.join().unwrap();

        assert!(saw_retry.load(std::sync::atomic::Ordering::Acquire), "404 in batch download must surface NetworkJobFailedDialog");
        let report = match ev {
            super::super::Event::ResourceBrowser(ResourceBrowserEvent::DownloadFinished(42, res)) => res.expect("partial batch returns report"),
            _ => panic!("unexpected event"),
        };
        assert_eq!(report.installed, 1);
        assert!(report.warnings.iter().any(|w| w.contains("Mod B")), "warnings={:?}", report.warnings);
        assert_eq!(fs::read(mods_dir.join("mod-a.jar")).unwrap(), mod_a_bytes);
        assert!(mods_dir.join(".index/mod-a.pw.toml").is_file());
        assert_eq!(fs::read(mods_dir.join("mod-b.jar")).unwrap(), existing_b_bytes);
        assert!(test_has_no_stage_temp_entries(&mods_dir));
    }

    #[test]
    fn apply_updates_stages_concurrently_commits_verified_and_preserves_failed_on_retry_abort() {
        use crate::system::progress::{RetryDecision, TaskProgress};
        use std::io::{BufRead, BufReader, Write};
        use std::net::TcpListener;

        let new_a_bytes = b"new-a-2.0-bytes";
        let new_b_bytes = b"new-b-2.0-bytes";
        let old_a_bytes = b"old-a-1.0-bytes";
        let old_b_bytes = b"old-b-1.0-bytes";

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            for _ in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut req_line = String::new();
                let _ = reader.read_line(&mut req_line);
                let mut line = String::new();
                while reader.read_line(&mut line).unwrap_or(0) > 0 {
                    if line == "\r\n" || line == "\n" {
                        break;
                    }
                    line.clear();
                }
                if req_line.contains("/new-a.jar") {
                    let _ = write!(
                        stream,
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        new_a_bytes.len()
                    );
                    let _ = stream.write_all(new_a_bytes);
                } else {
                    let _ = stream.write_all(
                        b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    );
                }
            }
        });

        let root = tempfile::tempdir().unwrap();
        let mods_dir = root.path().join("mods");
        fs::create_dir_all(mods_dir.join(".index")).unwrap();
        let old_a_path = mods_dir.join("old-a.jar");
        let old_b_path = mods_dir.join("old-b.jar");
        fs::write(&old_a_path, old_a_bytes).unwrap();
        fs::write(&old_b_path, old_b_bytes).unwrap();
        fs::write(mods_dir.join(".index/mod-a.pw.toml"), "filename = \"old-a.jar\"\n").unwrap();
        fs::write(mods_dir.join(".index/mod-b.pw.toml"), "filename = \"old-b.jar\"\n").unwrap();

        let make_upd = |id: &str, name: &str, old_path: PathBuf, new_name: &str, bytes: &[u8]| PendingResourceUpdate {
            name: name.into(),
            old_path,
            enabled: true,
            provider: ProviderTab::Modrinth,
            old_version: "1.0.0".into(),
            new_version: UnifiedVersion {
                id: format!("v2-{id}"),
                project_id: id.into(),
                name: "2.0.0".into(),
                version_number: "2.0.0".into(),
                version_type: "Release".into(),
                game_versions: vec!["1.21.1".into()],
                loaders: vec!["fabric".into()],
                changelog: None,
                filename: new_name.into(),
                size: bytes.len() as u64,
                download_url: Some(format!("http://{addr}/{new_name}")),
                browser_download_url: None,
                sha1: None,
                sha512: Some(test_sha512_hex(bytes)),
                md5: None,
                curseforge_file_id: None,
                dependencies: Vec::new(),
            },
            slug: id.into(),
            required_by: Vec::new(),
            maybe_installed: false,
            checked: true,
            target_folder: mods_dir.clone(),
        };

        let progress = TaskProgress::noop();
        progress.set_abortable(true, true);
        let prog_watcher = Arc::clone(&progress);
        let saw_retry = Arc::new(AtomicBool::new(false));
        let saw_retry_w = Arc::clone(&saw_retry);
        let watcher = thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(5);
            while Instant::now() < deadline {
                let snap = prog_watcher.snapshot();
                if snap.retry_prompt.is_some() {
                    saw_retry_w.store(true, std::sync::atomic::Ordering::Release);
                    prog_watcher.resolve_retry(RetryDecision::Abort);
                    return;
                }
                if snap.finished {
                    return;
                }
                thread::sleep(Duration::from_millis(10));
            }
        });

        let ctx = Context::default();
        let (tx, rx) = mpsc::channel();
        spawn_apply_updates_with_progress(
            &ctx,
            &tx,
            vec![
                make_upd("mod-a", "Mod A", old_a_path.clone(), "new-a.jar", new_a_bytes),
                make_upd("mod-b", "Mod B", old_b_path.clone(), "new-b.jar", new_b_bytes),
            ],
            None,
            Some(Arc::clone(&progress)),
        );

        let ev = rx.recv_timeout(Duration::from_secs(5)).expect("apply finished");
        progress.finish();
        watcher.join().unwrap();
        server.join().unwrap();

        assert!(saw_retry.load(std::sync::atomic::Ordering::Acquire));
        let (msg, warnings) = match ev {
            super::super::Event::ResourceUpdateApplied(res) => res.expect("partial apply returns ok with warning"),
            _ => panic!("unexpected event"),
        };
        assert_eq!(msg, "Updated 1 resource(s).");
        assert!(warnings.iter().any(|w| w.contains("Mod B")), "warnings={warnings:?}");
        assert!(!old_a_path.exists());
        assert_eq!(fs::read(mods_dir.join("new-a.jar")).unwrap(), new_a_bytes);
        assert_eq!(fs::read(&old_b_path).unwrap(), old_b_bytes);
        assert!(!mods_dir.join("new-b.jar").exists());
        assert!(mods_dir.join(".index/mod-b.pw.toml").is_file());
        assert!(test_has_no_stage_temp_entries(&mods_dir));
    }

    #[test]
    fn progress_dialog_abort_halts_batch_and_apply_without_committing_staged_files() {
        use crate::system::progress::{TaskProgress, TaskStepState};
        use std::io::{BufRead, BufReader, Write};
        use std::net::TcpListener;

        let mod_a_bytes = b"staged-first-payload";
        let mod_b_bytes = b"held-second-payload";

        let run_held_server = |mod_a_path: &'static str| {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = listener.local_addr().unwrap();
            let (release_tx, release_rx) = mpsc::channel::<()>();
            let release_rx = Arc::new(Mutex::new(release_rx));
            let handle = thread::spawn(move || {
                let mut workers = Vec::new();
                for _ in 0..2 {
                    let (mut stream, _) = listener.accept().unwrap();
                    let release_rx = Arc::clone(&release_rx);
                    workers.push(thread::spawn(move || {
                        let mut reader = BufReader::new(stream.try_clone().unwrap());
                        let mut req_line = String::new();
                        let _ = reader.read_line(&mut req_line);
                        let mut line = String::new();
                        while reader.read_line(&mut line).unwrap_or(0) > 0 {
                            if line == "\r\n" || line == "\n" {
                                break;
                            }
                            line.clear();
                        }
                        if req_line.contains(mod_a_path) {
                            let _ = write!(
                                stream,
                                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                mod_a_bytes.len()
                            );
                            let _ = stream.write_all(mod_a_bytes);
                        } else {
                            let _ = release_rx
                                .lock()
                                .unwrap()
                                .recv_timeout(Duration::from_secs(5));
                            let _ = stream.write_all(
                                b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                            );
                        }
                    }));
                }
                for w in workers {
                    let _ = w.join();
                }
            });
            (addr, release_tx, handle)
        };

        // 1. Batch download ProgressDialog Abort
        let (addr1, release1, srv1) = run_held_server("/mod-a.jar");
        let root = tempfile::tempdir().unwrap();
        let mods_dir = root.path().join("mods");
        fs::create_dir_all(&mods_dir).unwrap();
        let progress1 = TaskProgress::noop();
        progress1.set_abortable(true, true);
        let ctx = Context::default();
        let (tx, rx) = mpsc::channel();
        let items = vec![
            test_modrinth_selected("mod-a", "Mod A", "mod-a.jar", format!("http://{addr1}/mod-a.jar"), mod_a_bytes, mods_dir.clone()),
            test_modrinth_selected("mod-b", "Mod B", "mod-b.jar", format!("http://{addr1}/mod-b.jar"), mod_b_bytes, mods_dir.clone()),
        ];
        spawn_download_batch_with_progress(&ctx, &tx, 1, items, "1.21.1".into(), vec!["fabric".into()], false, HashSet::new(), None, Some(Arc::clone(&progress1)));

        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if progress1.snapshot().steps.iter().any(|s| s.state == TaskStepState::Succeeded) {
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        assert!(progress1.snapshot().steps.iter().any(|s| s.state == TaskStepState::Succeeded));
        progress1.abort();
        let _ = release1.send(());
        let ev1 = rx.recv_timeout(Duration::from_secs(5)).expect("aborted batch finishes");
        srv1.join().unwrap();
        match ev1 {
            super::super::Event::ResourceBrowser(ResourceBrowserEvent::DownloadFinished(1, res)) => assert!(res.is_err()),
            _ => panic!("unexpected event"),
        }
        assert!(!mods_dir.join("mod-a.jar").exists(), "aborted batch must NOT commit staged mod-a");
        assert!(!mods_dir.join("mod-b.jar").exists());
        assert!(test_has_no_stage_temp_entries(&mods_dir));

        // 2. Apply updates ProgressDialog Abort
        let (addr2, release2, srv2) = run_held_server("/new-a.jar");
        let old_a_path = mods_dir.join("old-a.jar");
        let old_b_path = mods_dir.join("old-b.jar");
        fs::write(&old_a_path, b"old-a").unwrap();
        fs::write(&old_b_path, b"old-b").unwrap();
        let make_upd = |id: &str, name: &str, old_path: PathBuf, new_name: &str, bytes: &[u8]| PendingResourceUpdate {
            name: name.into(),
            old_path,
            enabled: true,
            provider: ProviderTab::Modrinth,
            old_version: "1.0.0".into(),
            new_version: UnifiedVersion {
                id: format!("v2-{id}"),
                project_id: id.into(),
                name: "2.0.0".into(),
                version_number: "2.0.0".into(),
                version_type: "Release".into(),
                game_versions: vec!["1.21.1".into()],
                loaders: vec!["fabric".into()],
                changelog: None,
                filename: new_name.into(),
                size: bytes.len() as u64,
                download_url: Some(format!("http://{addr2}/{new_name}")),
                browser_download_url: None,
                sha1: None,
                sha512: Some(test_sha512_hex(bytes)),
                md5: None,
                curseforge_file_id: None,
                dependencies: Vec::new(),
            },
            slug: id.into(),
            required_by: Vec::new(),
            maybe_installed: false,
            checked: true,
            target_folder: mods_dir.clone(),
        };
        let progress2 = TaskProgress::noop();
        progress2.set_abortable(true, true);
        spawn_apply_updates_with_progress(
            &ctx,
            &tx,
            vec![
                make_upd("mod-a", "Mod A", old_a_path.clone(), "new-a.jar", mod_a_bytes),
                make_upd("mod-b", "Mod B", old_b_path.clone(), "new-b.jar", mod_b_bytes),
            ],
            None,
            Some(Arc::clone(&progress2)),
        );
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if progress2.snapshot().steps.iter().any(|s| s.state == TaskStepState::Succeeded) {
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        assert!(progress2.snapshot().steps.iter().any(|s| s.state == TaskStepState::Succeeded));
        progress2.abort();
        let _ = release2.send(());
        let ev2 = rx.recv_timeout(Duration::from_secs(5)).expect("aborted apply finishes");
        srv2.join().unwrap();
        match ev2 {
            super::super::Event::ResourceUpdateApplied(res) => assert!(res.is_err()),
            _ => panic!("unexpected event"),
        }
        assert_eq!(fs::read(&old_a_path).unwrap(), b"old-a");
        assert_eq!(fs::read(&old_b_path).unwrap(), b"old-b");
        assert!(!mods_dir.join("new-a.jar").exists(), "aborted apply must NOT commit staged new-a");
        assert!(test_has_no_stage_temp_entries(&mods_dir));
    }

    #[test]
    fn update_check_with_progress_runs_without_retry_dialog_preserves_failed_checks_and_aborts_cleanly() {
        use crate::system::progress::TaskProgress;
        use std::io::{BufRead, BufReader, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();
        let expected_hash = "a9".repeat(64);
        let expected_hash_on_server = expected_hash.clone();
        let api_url = format!("http://{addr}/v2");
        let _env = crate::build_config::EnvVarGuard::set("PRISM_MODRINTH_API_URL", &api_url);
        let server = thread::spawn(move || {
            use std::io::{ErrorKind, Read};
            let mut requests = 0;
            let deadline = std::time::Instant::now() + Duration::from_secs(15);
            while std::time::Instant::now() < deadline {
                let (mut stream, _) = match listener.accept() {
                    Ok(connection) => connection,
                    Err(error) if error.kind() == ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                        continue;
                    }
                    Err(error) => panic!("Could not accept mock Modrinth request: {error}"),
                };
                stream.set_nonblocking(false).unwrap();
                stream.set_read_timeout(Some(Duration::from_millis(500))).unwrap();
                let mut reader = BufReader::new(&mut stream);
                let mut request = String::new();
                if !reader.read_line(&mut request).is_ok_and(|read| read != 0) {
                    continue;
                }
                let mut line = String::new();
                let mut content_length = 0;
                while reader.read_line(&mut line).unwrap_or(0) > 0 && line != "\r\n" {
                    if let Some((name, value)) = line.split_once(':')
                        && name.eq_ignore_ascii_case("Content-Length")
                    {
                        content_length = value.trim().parse().unwrap_or(0);
                    }
                    line.clear();
                }
                let mut body = vec![0; content_length];
                let is_target = request.starts_with("POST /v2/version_files/update ")
                    && reader.read_exact(&mut body).is_ok()
                    && serde_json::from_slice::<serde_json::Value>(&body).is_ok_and(|value| {
                        value["hashes"] == serde_json::json!([expected_hash_on_server])
                    });
                if is_target && requests > 0 {
                    write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}").unwrap();
                    requests += 1;
                    if requests == 6 {
                        return;
                    }
                    continue;
                }
                let response = if is_target {
                    "HTTP/1.1 500 Internal Server Error"
                } else {
                    "HTTP/1.1 404 Not Found"
                };
                let sent = write!(stream, "{response}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                if is_target {
                    sent.unwrap();
                    requests += 1;
                }
            }
            panic!("Only received {requests} checks on the mock Modrinth server");
        });

        let temp = tempfile::tempdir().unwrap();
        let entry = ResourceEntry {
            hard_linked: false,
            mod_loader: String::new(),
            path: temp.path().join("sodium.jar"),
            file_name: "sodium.jar".into(),
            internal_id: "sodium".into(),
            name: "Sodium".into(),
            version: "0.6.0".into(),
            pack_format: None,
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
                lock_update: false,
                download_mode: "url".into(),
                download_url: String::new(),
                hash_format: "sha512".into(),
                hash: expected_hash,
                provider: "modrinth".into(),
                project_id: "AANobbMI".into(),
                version_id: "v1".into(),
            }),
        };

        let ctx = Context::default();
        let (tx, rx) = mpsc::channel();
        let saw_retry_prompt = Arc::new(AtomicBool::new(false));
        let saw_retry_clone = Arc::clone(&saw_retry_prompt);
        let prog_cell = Arc::new(std::sync::Mutex::new(None::<Arc<TaskProgress>>));
        let prog_cell_w = Arc::clone(&prog_cell);
        let progress = TaskProgress::new(
            "Please wait...",
            Arc::new(move || {
                if let Some(p) = prog_cell_w.lock().unwrap().as_ref()
                    && p.snapshot().retry_prompt.is_some()
                {
                    saw_retry_clone.store(true, std::sync::atomic::Ordering::Release);
                }
            }),
        );
        *prog_cell.lock().unwrap() = Some(Arc::clone(&progress));
        progress.set_status("Checking for updates...");
        progress.set_abortable(true, true);

        spawn_update_check_with_progress(
            &ctx,
            &tx,
            7,
            ResourceKind::Mods,
            temp.path().to_path_buf(),
            vec![entry.clone()],
            vec![entry.clone()],
            true,
            "1.21.1".into(),
            vec!["fabric".into()],
            UpdateChannel::AllReleases,
            false,
            None,
            Some(Arc::clone(&progress)),
        );

        let ev = rx.recv_timeout(Duration::from_secs(5)).expect("update check completed");
        assert!(!saw_retry_prompt.load(std::sync::atomic::Ordering::Acquire), "update check must use ask_retry = false");
        let snap = progress.snapshot();
        assert_eq!(snap.total, Some(1));
        assert_eq!(snap.current, 1);
        assert_eq!(snap.status, "Checking for updates...");
        match ev {
            super::super::Event::ResourceUpdatesChecked(ResourceUpdateCheckEvent::Completed(7, report)) => {
                assert!(!report.failed_checks.is_empty(), "500 must be recorded in failed_checks");
            }
            _ => panic!("expected Completed event"),
        }

        // A valid response with no matching hash is different from a transport error.
        for (channel, dependencies) in [
            (UpdateChannel::default(), false),
            (UpdateChannel::ReleasesOnly, false),
            (UpdateChannel::ReleasesAndBetas, false),
            (UpdateChannel::AllReleases, false),
            (UpdateChannel::AllReleases, true),
        ] {
            let report = check_updates_blocking(ResourceKind::Mods, temp.path(),
                std::slice::from_ref(&entry), std::slice::from_ref(&entry), true, "1.21.1",
                &["fabric".into()], channel, dependencies, None);
            assert!(report.updates.is_empty());
            assert_eq!(report.failed_checks.len(), 1);
            assert_eq!(report.failed_checks[0].0, "Sodium");
            assert!(report.failed_checks[0].1.starts_with("No valid version found"));
            assert_eq!(report.unavailable_paths, [entry.path.clone()]);
            if dependencies {
                check_unavailable_cancel(&ctx, &tx, temp.path(), report);
            }
        }

        // Pre-aborted check returns Cancelled(8) without hitting server or producing false modal.
        let aborted_progress = TaskProgress::noop();
        aborted_progress.abort();
        spawn_update_check_with_progress(
            &ctx,
            &tx,
            8,
            ResourceKind::Mods,
            temp.path().to_path_buf(),
            vec![entry.clone()],
            vec![entry],
            true,
            "1.21.1".into(),
            vec!["fabric".into()],
            UpdateChannel::AllReleases,
            false,
            None,
            Some(aborted_progress),
        );
        let ev2 = rx.recv_timeout(Duration::from_secs(5)).expect("cancelled update check event");
        assert!(matches!(
            ev2,
            super::super::Event::ResourceUpdatesChecked(ResourceUpdateCheckEvent::Cancelled(8))
        ));

        server.join().unwrap();
    }

    fn check_unavailable_cancel(ctx: &Context, tx: &mpsc::Sender<super::super::Event>, root: &Path, report: ResourceUpdateReport) {
        let mut art = super::super::Artwork::new(ctx);
        let mut dlg = ResourceUpdateDialog::from_report(report);
        let mut frame = |dlg: &mut ResourceUpdateDialog, events| {
            let mut action = UpdateDialogAction::KeepOpen;
            let out = ctx.run(egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(950.0, 720.0))),
                events, ..Default::default()
            }, |ctx| action = dlg.show_with_enabled(ctx, &mut art, root, tx, None, true));
            (out, action)
        };
        let _ = frame(&mut dlg, vec![]);
        for label in ["Disable unavailable mods", "Disable unavailable mods", "Cancel"] {
            let (out, _) = frame(&mut dlg, vec![]);
            let pos = test_find_text_rect(&out, label).unwrap().center();
            let button = |pressed| egui::Event::PointerButton {
                pos, pressed, button: egui::PointerButton::Primary, modifiers: egui::Modifiers::NONE,
            };
            let previous = dlg.failed_msg_state.checked;
            let _ = frame(&mut dlg, vec![egui::Event::PointerMoved(pos), button(true)]);
            let (_, action) = frame(&mut dlg, vec![button(false)]);
            if label == "Cancel" {
                assert!(matches!(action, UpdateDialogAction::Closed));
                assert!(!dlg.disable_unavailable);
            } else {
                assert_ne!(dlg.failed_msg_state.checked, previous);
            }
        }
    }

    #[test]
    fn replace_single_resource_with_progress_retries_and_commits_atomically() {
        use crate::system::progress::{RetryDecision, TaskProgress};
        use std::io::{BufRead, BufReader, Write};
        use std::net::TcpListener;

        let new_bytes = b"replaced-jar-v2";
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            for attempt in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut line = String::new();
                while reader.read_line(&mut line).unwrap_or(0) > 0 {
                    if line == "\r\n" || line == "\n" {
                        break;
                    }
                    line.clear();
                }
                if attempt == 0 {
                    let _ = stream.write_all(
                        b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    );
                } else {
                    let _ = write!(
                        stream,
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        new_bytes.len()
                    );
                    let _ = stream.write_all(new_bytes);
                }
            }
        });

        let root = tempfile::tempdir().unwrap();
        let mods_dir = root.path().join("mods");
        fs::create_dir_all(mods_dir.join(".index")).unwrap();
        let old_path = mods_dir.join("old-mod.jar");
        fs::write(&old_path, b"old-jar-v1").unwrap();
        fs::write(mods_dir.join(".index/old-slug.pw.toml"), "filename = \"old-mod.jar\"\n").unwrap();

        let progress = TaskProgress::noop();
        progress.set_abortable(true, true);
        let prog_w = Arc::clone(&progress);
        let saw_retry = Arc::new(AtomicBool::new(false));
        let saw_retry_w = Arc::clone(&saw_retry);
        let watcher = thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(5);
            while Instant::now() < deadline {
                let snap = prog_w.snapshot();
                if snap.retry_prompt.is_some() {
                    saw_retry_w.store(true, std::sync::atomic::Ordering::Release);
                    prog_w.resolve_retry(RetryDecision::Retry);
                    return;
                }
                if snap.finished {
                    return;
                }
                thread::sleep(Duration::from_millis(10));
            }
        });

        let ver = UnifiedVersion {
            id: "v2".into(),
            project_id: "proj".into(),
            name: "2.0.0".into(),
            version_number: "2.0.0".into(),
            version_type: "Release".into(),
            game_versions: vec!["1.21.1".into()],
            loaders: vec!["fabric".into()],
            changelog: None,
            filename: "new-mod.jar".into(),
            size: new_bytes.len() as u64,
            download_url: Some(format!("http://{addr}/new-mod.jar")),
            browser_download_url: None,
            sha1: None,
            sha512: Some(test_sha512_hex(new_bytes)),
            md5: None,
            curseforge_file_id: None,
            dependencies: Vec::new(),
        };
        let ctx = Context::default();
        let (tx, rx) = mpsc::channel();
        spawn_replace_single_resource_with_progress(
            &ctx,
            &tx,
            99,
            mods_dir.clone(),
            ResourceKind::Mods,
            old_path.clone(),
            true,
            ProviderTab::Modrinth,
            "My Mod".into(),
            "old-slug".into(),
            ver,
            None,
            Some(Arc::clone(&progress)),
        );

        let ev = rx.recv_timeout(Duration::from_secs(5)).expect("replace finished");
        progress.finish();
        watcher.join().unwrap();
        server.join().unwrap();

        assert!(saw_retry.load(std::sync::atomic::Ordering::Acquire));
        match ev {
            super::super::Event::ResourceBrowser(ResourceBrowserEvent::DownloadFinished(99, res)) => {
                let rep = res.expect("retry succeeded");
                assert_eq!(rep.installed, 1);
            }
            _ => panic!("unexpected event"),
        }
        assert!(!old_path.exists());
        assert_eq!(fs::read(mods_dir.join("new-mod.jar")).unwrap(), new_bytes);
        let updated_toml = fs::read_to_string(mods_dir.join(".index/old-slug.pw.toml")).unwrap();
        assert!(updated_toml.contains("new-mod.jar"));
        assert!(updated_toml.contains("v2"));
        assert!(test_has_no_stage_temp_entries(&mods_dir));
    }

    #[test]
    fn resolve_review_dependencies_reports_steps_without_retry_prompt_and_preserves_warnings() {
        use crate::system::progress::TaskProgress;
        use std::io::{BufRead, BufReader, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_s = Arc::clone(&stop);
        listener.set_nonblocking(true).unwrap();
        let server = thread::spawn(move || {
            while !stop_s.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                        let mut reader = BufReader::new(stream.try_clone().unwrap());
                        let mut req_line = String::new();
                        let _ = reader.read_line(&mut req_line);
                        let mut line = String::new();
                        while reader.read_line(&mut line).unwrap_or(0) > 0 {
                            if line == "\r\n" || line == "\n" {
                                break;
                            }
                            line.clear();
                        }
                        if req_line.contains("/v2/project/dep-ok/version") {
                            let body = serde_json::json!([{
                                "id": "dep-ok-v1",
                                "project_id": "dep-ok",
                                "name": "1.0.0",
                                "version_number": "1.0.0",
                                "version_type": "release",
                                "date_published": "2026-01-01T00:00:00Z",
                                "game_versions": ["1.21.1"],
                                "loaders": ["fabric"],
                                "dependencies": [{"version_id": "leaf-pinned", "dependency_type": "required"}],
                                "files": [{
                                    "filename": "dep-ok.jar",
                                    "primary": true,
                                    "size": 10,
                                    "url": "https://cdn.modrinth.com/dep-ok.jar",
                                    "hashes": {"sha512": "a".repeat(128)}
                                }]
                            }])
                            .to_string();
                            let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", body.len(), body);
                        } else if req_line.contains("/v2/project/dep-ok") {
                            let body = serde_json::json!({
                                "id": "dep-ok",
                                "title": "Dep OK",
                                "description": "Valid dep",
                                "slug": "dep-ok"
                            })
                            .to_string();
                            let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", body.len(), body);
                        } else if req_line.contains("/v2/version/leaf-pinned") {
                            let body = serde_json::json!({
                                "id": "leaf-pinned", "project_id": "dep-leaf", "name": "Pinned leaf",
                                "version_number": "0.9", "version_type": "release", "date_published": "2026-01-01T00:00:00Z",
                                "game_versions": ["1.21.1"], "loaders": ["fabric"],
                                "dependencies": [
                                    {"project_id": "root", "dependency_type": "required"},
                                    {"project_id": "dep-ok", "dependency_type": "required"}
                                ],
                                "files": [{"filename": "dep-leaf.jar", "primary": true, "size": 10,
                                    "url": "https://cdn.modrinth.com/dep-leaf.jar", "hashes": {"sha512": "a".repeat(128)}}]
                            }).to_string();
                            let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", body.len(), body);
                        } else if req_line.contains("GET /v2/project/dep-leaf ") {
                            let body = r#"{"id":"dep-leaf","title":"Leaf","description":"Nested mod","slug":"dep-leaf"}"#;
                            let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", body.len(), body);
                        } else {
                            let _ = stream.write_all(b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(10));
                    }
                    Err(_) => break,
                }
            }
        });

        let api_url = format!("http://{addr}/v2");
        let _env = crate::build_config::EnvVarGuard::set("PRISM_MODRINTH_API_URL", &api_url);

        let root = tempfile::tempdir().unwrap();
        let mods_dir = root.path().join("mods");
        let mut base = test_modrinth_selected(
            "root",
            "Root Mod",
            "root.jar",
            "https://cdn.modrinth.com/root.jar".into(),
            b"root",
            mods_dir,
        );
        base.version.dependencies = vec![
            UnifiedDependency {
                project_id: Some("dep-ok".into()),
                version_id: None,
                dep_type: "required".into(),
            },
            UnifiedDependency {
                project_id: Some("dep-fail".into()),
                version_id: None,
                dep_type: "required".into(),
            },
            UnifiedDependency { project_id: Some("bundled".into()), version_id: None, dep_type: "required".into() },
            UnifiedDependency { project_id: Some("bundled".into()), version_id: None, dep_type: "embedded".into() },
            UnifiedDependency { project_id: None, version_id: Some("already-pinned".into()), dep_type: "required".into() },
        ];

        let saw_retry = Arc::new(AtomicBool::new(false));
        let saw_retry_w = Arc::clone(&saw_retry);
        let saw_first_batch = Arc::new(AtomicBool::new(false));
        let saw_first_batch_w = Arc::clone(&saw_first_batch);
        let cell = Arc::new(Mutex::new(None::<Arc<TaskProgress>>));
        let cell_w = Arc::clone(&cell);
        let progress = TaskProgress::new(
            "Please wait...",
            Arc::new(move || {
                if let Some(p) = cell_w.lock().unwrap().as_ref() {
                    let snapshot = p.snapshot();
                    if snapshot.retry_prompt.is_some() {
                        saw_retry_w.store(true, Ordering::Release);
                    }
                    if snapshot.is_multi_step && snapshot.total == Some(2) {
                        saw_first_batch_w.store(true, Ordering::Release);
                    }
                }
            }),
        );
        *cell.lock().unwrap() = Some(Arc::clone(&progress));
        progress.set_status("Searching for dependencies...");
        progress.set_abortable(true, true);
        let cancel = progress.cancelled_arc();

        let ctx = Context::default();
        let (tx, rx) = mpsc::channel();
        spawn_resolve_review_dependencies(
            &ctx,
            &tx,
            12,
            vec![base],
            "1.21.1".into(),
            vec!["fabric".into()],
            HashSet::new(),
            dependency_resolution::InstalledDependencies {
                versions: HashMap::from([((ProviderTab::Modrinth, "installed".into()), "already-pinned".into())]),
                ..Default::default()
            },
            None,
            cancel,
            Some(Arc::clone(&progress)),
        );

        let ev = rx.recv_timeout(Duration::from_secs(5)).expect("deps resolved");
        stop.store(true, Ordering::Relaxed);
        server.join().unwrap();

        assert!(!saw_retry.load(Ordering::Acquire), "dep resolution must use ask_retry = false");
        assert!(saw_first_batch.load(Ordering::Acquire));
        match ev {
            super::super::Event::ResourceBrowser(ResourceBrowserEvent::DependenciesResolved(
                12,
                items,
                warnings,
            )) => {
                assert_eq!(items.len(), 3);
                let parent = items.iter().find(|item| item.download.project.id == "dep-ok").unwrap();
                assert_eq!(parent.required_by, ["Leaf", "Root Mod"]);
                let leaf = items.iter().find(|item| item.download.project.id == "dep-leaf").unwrap();
                assert_eq!(leaf.download.version.id, "leaf-pinned");
                assert_eq!(leaf.required_by, ["Dep OK"]);
                assert_eq!(warnings.len(), 1);
                assert!(
                    warnings.iter().any(|w| w.contains("dep-fail")),
                    "warnings={warnings:?}"
                );
            }
            _ => panic!("unexpected event"),
        }
    }
}
