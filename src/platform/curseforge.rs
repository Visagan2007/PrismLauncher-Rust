use anyhow::{Context, Result, ensure};
use md5::Md5;
use reqwest::blocking::{Client, ClientBuilder, RequestBuilder, Response};
use reqwest::{StatusCode, Url, header, redirect};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha1::{Digest, Sha1};
use std::collections::{BTreeSet, HashMap};
use std::fmt;
use std::fs::File;
use std::io::{self, Cursor, Read, Seek, Write};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use crate::system::http::{self, DigestKind, ExpectedHash, TransferError};
use crate::system::progress::{TaskProgress, TaskStepHandle, truncate_url_human_friendly};

pub const MINECRAFT_GAME_ID: u32 = 432;
pub const MODPACK_CLASS_ID: u32 = 4471;
pub const MOD_CLASS_ID: u32 = 6;
pub(crate) const WORLD_CLASS_ID: u32 = 17;
pub(crate) const DATAPACK_CLASS_ID: u32 = 6945;

const SEARCH_PAGE_SIZE: usize = 25;
const FILE_PAGE_SIZE: usize = 50;
const API_RESULT_LIMIT: usize = 10_000;
const MAX_ICON_BYTES: u64 = 16 * 1024 * 1024;
const MAX_ICON_DIMENSION: u32 = 4096;
/// Upper bound for any single JSON API response held in memory.
const MAX_API_BODY_BYTES: u64 = 32 * 1024 * 1024;
const COPY_BUFFER_BYTES: usize = 64 * 1024;
const FORGECDN_ORIGINS: &[&str] = &[
    "edge.forgecdn.net",
    "media.forgecdn.net",
    "mediafilez.forgecdn.net",
    "mediafiles.forgecdn.net",
];

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct FlameModLoader {
    pub id: String,
    #[serde(default)]
    pub primary: bool,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct FlameFileRef {
    #[serde(rename = "projectID")]
    pub project_id: u32,
    #[serde(rename = "fileID")]
    pub file_id: u32,
    #[serde(default)]
    pub required: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FlameSearchItem {
    pub id: u32,
    #[serde(default, deserialize_with = "null_as_default")]
    pub name: String,
    #[serde(default, deserialize_with = "null_as_default")]
    pub slug: String,
    #[serde(default, deserialize_with = "null_as_default")]
    pub summary: String,
    pub logo: Option<FlameLogo>,
    #[serde(default, deserialize_with = "null_as_default")]
    pub authors: Vec<FlameAuthor>,
    #[serde(default, deserialize_with = "null_as_default")]
    pub links: FlameLinks,
    pub description: Option<String>,
    pub class_id: Option<u32>,
    pub allow_mod_distribution: Option<bool>,
    is_available: Option<bool>,
}

fn null_as_default<'de, D: serde::Deserializer<'de>, T: Default + Deserialize<'de>>(
    deserializer: D,
) -> std::result::Result<T, D::Error> {
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FlameLogo {
    pub thumbnail_url: Option<String>,
    pub url: Option<String>,
}

impl FlameLogo {
    pub fn download_url(&self) -> Option<&str> {
        self.thumbnail_url
            .as_deref()
            .filter(|url| !url.is_empty())
            .or_else(|| self.url.as_deref().filter(|url| !url.is_empty()))
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct FlameAuthor {
    pub name: String,
    pub url: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FlameLinks {
    pub website_url: Option<String>,
    pub issues_url: Option<String>,
    pub source_url: Option<String>,
    pub wiki_url: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct FlameCategory {
    pub id: u32,
    pub name: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum FlameSort {
    #[default]
    Featured = 1,
    Popularity = 2,
    LastUpdated = 3,
    Name = 4,
    Author = 5,
    Downloads = 6,
    Category = 7,
    GameVersion = 8,
}

impl FlameSort {
    pub const ALL: [Self; 8] = [
        Self::Featured,
        Self::Popularity,
        Self::LastUpdated,
        Self::Name,
        Self::Author,
        Self::Downloads,
        Self::Category,
        Self::GameVersion,
    ];

    /// Text sorts read naturally A-Z; everything else is biggest/newest first.
    pub fn order(self) -> &'static str {
        match self {
            Self::Name | Self::Author => "asc",
            _ => "desc",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Featured => "Sort by Featured",
            Self::Popularity => "Sort by Popularity",
            Self::LastUpdated => "Sort by Last Updated",
            Self::Name => "Sort by Name",
            Self::Author => "Sort by Author",
            Self::Downloads => "Sort by Total Downloads",
            Self::Category => "Sort by Category",
            Self::GameVersion => "Sort by Game Version",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FlameFilters {
    pub loaders: Vec<String>,
    pub minecraft_version: Option<String>,
    pub categories: Vec<u32>,
    pub release_types: Vec<String>,
}

impl FlameFilters {
    fn matches_version(&self, version: &FlameVersion) -> bool {
        let loader_matches = self.loaders.is_empty()
            || version.loaders.is_empty()
            || self.loaders.iter().any(|loader| {
                version
                    .loaders
                    .iter()
                    .any(|version_loader| version_loader.eq_ignore_ascii_case(loader))
            });
        let channel_matches = self.release_types.is_empty()
            || self.release_types.iter().any(|channel| {
                channel
                    .eq_ignore_ascii_case(release_label(version.release_type).unwrap_or("Unknown"))
            });
        let minecraft_matches = self
            .minecraft_version
            .as_ref()
            .is_none_or(|selected| version.game_versions.contains(selected));
        loader_matches && channel_matches && minecraft_matches
    }
}

#[derive(Debug)]
pub struct FlameSearchPage {
    pub packs: Vec<FlameSearchItem>,
    pub total: usize,
    pub next_offset: Option<usize>,
    pub direct_match: bool,
}

#[derive(Clone, Debug)]
pub struct FlameVersion {
    pub id: u32,
    pub name: String,
    pub date_published: String,
    pub game_versions: Vec<String>,
    pub loaders: Vec<String>,
    pub release_type: u8,
    pub dependencies: Vec<FlameDependency>,
    pub archive: FlameResolvedFile,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FlameDependency {
    pub mod_id: u32,
    relation_type: u32,
}

impl FlameDependency {
    pub fn kind(&self) -> &'static str {
        match self.relation_type {
            1 => "embedded",
            2 => "optional",
            3 => "required",
            4 => "tool",
            5 => "incompatible",
            6 => "include",
            _ => "unknown",
        }
    }
}

impl FlameVersion {
    pub fn display_name(&self) -> String {
        let game = match self.game_versions.first() {
            Some(first)
                if !self
                    .game_versions
                    .iter()
                    .any(|version| self.name.contains(version)) =>
            {
                format!(" for {first}")
            }
            _ => String::new(),
        };
        let release = release_label(self.release_type)
            .map_or_else(String::new, |label| format!(" [{label}]"));
        format!("{}{game}{release}", self.name)
    }
}

pub(crate) fn file_fingerprint(input: &mut File, cancelled: &AtomicBool) -> Result<u32> {
    const MIX: u32 = 0x5bd1_e995;
    let is_data = |byte: &u8| !matches!(byte, 9 | 10 | 13 | 32);
    let mut buffer = [0; 32 * 1024];
    let mut length = 0_u32;
    loop {
        ensure!(!cancelled.load(Ordering::Relaxed), "CurseForge fingerprint cancelled");
        let read = input.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        length =
            length.wrapping_add(buffer[..read].iter().filter(|byte| is_data(byte)).count() as u32);
    }
    input.rewind()?;
    let mut hash = 1 ^ length;
    let mut word = [0; 4];
    let mut index = 0;
    loop {
        ensure!(!cancelled.load(Ordering::Relaxed), "CurseForge fingerprint cancelled");
        let read = input.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        for byte in buffer[..read].iter().copied().filter(is_data) {
            word[index] = byte;
            index += 1;
            if index == word.len() {
                let mixed = u32::from_le_bytes(word).wrapping_mul(MIX);
                hash = hash.wrapping_mul(MIX) ^ (mixed ^ (mixed >> 24)).wrapping_mul(MIX);
                word = [0; 4];
                index = 0;
            }
        }
    }
    if index != 0 {
        hash = (hash ^ u32::from_le_bytes(word)).wrapping_mul(MIX);
    }
    hash = (hash ^ (hash >> 13)).wrapping_mul(MIX);
    Ok(hash ^ (hash >> 15))
}


fn release_label(release_type: u8) -> Option<&'static str> {
    match release_type {
        1 => Some("Release"),
        2 => Some("Beta"),
        3 => Some("Alpha"),
        _ => None,
    }
}

#[derive(Clone, Debug)]
pub struct FlameResolvedFile {
    pub project_id: u32,
    pub project_class_id: Option<u32>,
    pub file_id: u32,
    pub file_name: String,
    pub target_folder: String,
    pub size: u64,
    pub sha1: Option<String>,
    pub md5: Option<String>,
    pub download_url: Option<String>,
    pub browser_download_url: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FlameFileMetadata {
    id: u32,
    mod_id: u32,
    file_name: String,
    file_length: u64,
    download_url: Option<String>,
    is_available: Option<bool>,
    #[serde(default, deserialize_with = "null_as_default")]
    hashes: Vec<FlameHash>,
    #[serde(default, deserialize_with = "null_as_default")]
    game_versions: Vec<String>,
    #[serde(default, deserialize_with = "null_as_default")]
    dependencies: Vec<FlameDependency>,
    #[serde(default, deserialize_with = "null_as_default")]
    release_type: u8,
    #[serde(default, deserialize_with = "null_as_default")]
    display_name: String,
    #[serde(default, deserialize_with = "null_as_default")]
    file_date: String,
}

#[derive(Deserialize)]
struct FlameHash {
    algo: u8,
    value: String,
}

impl FlameFileMetadata {
    fn resolve(&self, project: &FlameSearchItem) -> Result<FlameResolvedFile> {
        self.resolve_for(project, false)
    }

    fn resolve_for(&self, project: &FlameSearchItem, pinned_pack_file: bool) -> Result<FlameResolvedFile> {
        ensure!(
            self.mod_id == project.id,
            "CurseForge returned project {} for a file belonging to project {}",
            project.id,
            self.mod_id
        );
        ensure!(
            !self.file_name.is_empty() && self.file_length > 0,
            "CurseForge returned incomplete metadata for file {}",
            self.id
        );
        let download_url = if project.allow_mod_distribution == Some(false)
            || self.is_available == Some(false)
            // A delisted project can still have distributable historical files
            // pinned in a manifest. Require affirmative file and distribution
            // flags in that case, and only use the URL supplied by the API.
            || (project.is_available == Some(false)
                && !(pinned_pack_file && self.is_available == Some(true)
                    && project.allow_mod_distribution == Some(true)))
        {
            None
        } else {
            self.download_url
                .clone()
                .filter(|url| !url.trim().is_empty())
        };
        let hash = |algorithm| {
            self.hashes
                .iter()
                .find(|hash| hash.algo == algorithm)
                .map(|hash| hash.value.clone())
        };
        Ok(FlameResolvedFile {
            project_id: project.id,
            project_class_id: project.class_id,
            file_id: self.id,
            file_name: self.file_name.clone(),
            target_folder: if project.class_id == Some(WORLD_CLASS_ID) {
                "saves"
            } else {
                "mods"
            }
            .to_owned(),
            size: self.file_length,
            sha1: hash(1),
            md5: hash(2),
            download_url,
            browser_download_url: project
                .links
                .website_url
                .as_deref()
                .and_then(|url| browser_download_url(url, self.id)),
        })
    }

    fn version(&self, project: &FlameSearchItem) -> Result<FlameVersion> {
        let game_versions = self
            .game_versions
            .iter()
            .filter(|value| value.contains('.'))
            .cloned()
            .collect();
        let loaders = self
            .game_versions
            .iter()
            .filter(|value| {
                [
                    "neoforge",
                    "forge",
                    "cauldron",
                    "liteloader",
                    "fabric",
                    "quilt",
                ]
                .iter()
                .any(|loader| value.eq_ignore_ascii_case(loader))
            })
            .map(|value| value.to_ascii_lowercase())
            .collect();
        Ok(FlameVersion {
            id: self.id,
            name: self.display_name.clone(),
            date_published: self.file_date.clone(),
            game_versions,
            loaders,
            release_type: self.release_type,
            dependencies: self.dependencies.clone(),
            archive: self.resolve(project)?,
        })
    }
}

fn browser_download_url(website: &str, file_id: u32) -> Option<String> {
    let mut url = Url::parse(website).ok()?;
    if !is_https_origin(&url, &["www.curseforge.com", "curseforge.com"]) {
        return None;
    }
    url.set_query(None);
    url.set_fragment(None);
    url.path_segments_mut()
        .ok()?
        .pop_if_empty()
        .push("download")
        .push(&file_id.to_string());
    Some(url.to_string())
}

#[derive(Deserialize)]
struct DataResponse<T> {
    data: T,
    pagination: Option<Pagination>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Pagination {
    total_count: usize,
}

fn next_page(
    offset: usize,
    page_size: usize,
    count: usize,
    pagination: Option<&Pagination>,
) -> Option<usize> {
    let next = offset.checked_add(count)?;
    let more = pagination.map_or(count == page_size, |page| next < page.total_count);
    (count > 0 && more && next < API_RESULT_LIMIT).then_some(next)
}

#[derive(Debug, PartialEq, Eq)]
pub enum FlameApiError {
    MissingCredential,
    InvalidCredential,
    Unauthorized,
    Forbidden,
    NotFound,
    RateLimited { retry_after_seconds: Option<u64> },
    UnexpectedStatus(StatusCode),
    MissingProject { project_id: u32 },
    MissingFile { project_id: u32, file_id: u32 },
    BlockedDownload { project_id: u32, file_id: u32 },
}

impl fmt::Display for FlameApiError {
    fn fmt(&self, output: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingCredential => output.write_str("CurseForge requires a configured API key. Set an API key in Services or define PRISM_CURSEFORGE_API_KEY."),
            Self::InvalidCredential => output.write_str("The configured CurseForge API key has an invalid format."),
            Self::Unauthorized => output.write_str("CurseForge rejected the API key (HTTP 401)."),
            Self::Forbidden => output.write_str("CurseForge denied access (HTTP 403). Check the API key and its permissions."),
            Self::NotFound => output.write_str("CurseForge did not find the requested project or file (HTTP 404)."),
            Self::RateLimited { retry_after_seconds: Some(seconds) } => write!(output, "CurseForge rate limited the request (HTTP 429). Retry after {seconds} seconds."),
            Self::RateLimited { retry_after_seconds: None } => output.write_str("CurseForge rate limited the request (HTTP 429). Try again later."),
            Self::UnexpectedStatus(status) => write!(output, "CurseForge returned HTTP {status}."),
            Self::MissingProject { project_id } => write!(output, "CurseForge project {project_id} was missing from the API response."),
            Self::MissingFile { project_id, file_id } => write!(output, "CurseForge project {project_id} file {file_id} was missing from the API response."),
            Self::BlockedDownload { project_id, file_id } => write!(output, "CurseForge project {project_id} file {file_id} is not available for automatic download."),
        }
    }
}

impl std::error::Error for FlameApiError {}

static CURSEFORGE_API_CLIENT: crate::system::http::DynamicClientCache =
    crate::system::http::DynamicClientCache::new();

#[derive(Clone)]
pub struct CurseForgeClient {
    client: Client,
    api_key: header::HeaderValue,
    api_base: String,
}

impl CurseForgeClient {
    pub fn from_config() -> Result<Self> {
        let key = std::env::var("PRISM_CURSEFORGE_API_KEY").ok();
        let key = key
            .as_deref()
            .filter(|k| !k.trim().is_empty())
            .or_else(|| crate::build_config::curseforge_api_key());
        let key = key.ok_or(FlameApiError::MissingCredential)?;
        Self::new(key)
    }

    pub fn new(api_key: &str) -> Result<Self> {
        let api_base = crate::build_config::endpoints::curseforge_api();
        let key = Self::parse_key(api_key)?;
        let client = CURSEFORGE_API_CLIENT.get_or_init(|| {
            client_builder()?
                .https_only(true)
                .redirect(redirect::Policy::none())
                .build()
                .context("Set up the CurseForge client")
        })?;
        Ok(Self {
            client: (*client).clone(),
            api_key: key,
            api_base,
        })
    }

    fn parse_key(api_key: &str) -> Result<header::HeaderValue> {
        let key = api_key.trim();
        ensure!(!key.is_empty(), FlameApiError::MissingCredential);
        let mut api_key =
            header::HeaderValue::from_str(key).map_err(|_| FlameApiError::InvalidCredential)?;
        api_key.set_sensitive(true);
        Ok(api_key)
    }

    #[cfg(test)]
    pub(crate) fn with_builder(api_key: &str, api_base: &str, builder: ClientBuilder) -> Result<Self> {
        let api_key = Self::parse_key(api_key)?;
        let client = builder
            .redirect(redirect::Policy::none())
            .build()
            .context("Set up the CurseForge client")?;
        Ok(Self {
            client,
            api_key,
            api_base: api_base.to_owned(),
        })
    }

    pub fn search_packs(
        &self,
        query: &str,
        sort: FlameSort,
        filters: &FlameFilters,
        offset: usize,
    ) -> Result<FlameSearchPage> {
        self.search_by_class(MODPACK_CLASS_ID, query, sort, filters, offset)
    }

    pub fn search_by_class(
        &self,
        class_id: u32,
        query: &str,
        sort: FlameSort,
        filters: &FlameFilters,
        offset: usize,
    ) -> Result<FlameSearchPage> {
        let query = query.trim();
        if offset == 0
            && let Some(project_id) = query
                .strip_prefix('#')
                .filter(|id| !id.is_empty() && id.bytes().all(|byte| byte.is_ascii_digit()))
                .and_then(|id| id.parse::<u32>().ok())
            && let Some(project) = self.direct_pack_in_class(project_id, class_id)?
        {
            return Ok(FlameSearchPage {
                packs: vec![project],
                total: 1,
                next_offset: None,
                direct_match: true,
            });
        }
        ensure!(
            offset < API_RESULT_LIMIT,
            "CurseForge search offset is outside the provider result limit"
        );
        ensure!(
            filters.categories.len() <= 10,
            "CurseForge supports up to 10 categories per search"
        );
        let page_size = SEARCH_PAGE_SIZE.min(API_RESULT_LIMIT - offset);
        let client = self
            .client
            .get(format!("{}/mods/search", self.api_base))
            .query(&[
                ("gameId", MINECRAFT_GAME_ID.to_string()),
                ("classId", class_id.to_string()),
                ("index", offset.to_string()),
                ("pageSize", page_size.to_string()),
                ("searchFilter", query.to_owned()),
                ("sortField", (sort as u8).to_string()),
                ("sortOrder", sort.order().to_owned()),
            ]);
        let loaders: Vec<_> = [
            ("neoforge", 6),
            ("forge", 1),
            ("cauldron", 2),
            ("liteloader", 3),
            ("fabric", 4),
            ("quilt", 5),
        ]
            .into_iter()
            .filter_map(|(known, id)| {
                filters
                    .loaders
                    .iter()
                    .any(|loader| loader.eq_ignore_ascii_case(known))
                    .then_some(id)
            })
            .collect();
        let client = if loaders.is_empty() {
            client
        } else {
            client.query(&[("modLoaderTypes", json!(loaders).to_string())])
        };
        let client = if filters.categories.is_empty() {
            client
        } else {
            client.query(&[("categoryIds", json!(filters.categories).to_string())])
        };
        let client = match &filters.minecraft_version {
            Some(version) if !version.is_empty() => client.query(&[("gameVersion", version)]),
            _ => client,
        };
        let result: DataResponse<Vec<FlameSearchItem>> =
            self.request(client, "Search CurseForge modpacks")?;
        let count = result.data.len();
        Ok(FlameSearchPage {
            total: result
                .pagination
                .as_ref()
                .map_or(offset + count, |page| page.total_count),
            next_offset: next_page(offset, page_size, count, result.pagination.as_ref()),
            packs: result.data,
            direct_match: false,
        })
    }

    pub fn pack_details(&self, project_id: u32) -> Result<FlameSearchItem> {
        let mut project = self.project(project_id)?;
        project.description = self.description(project_id)?;
        Ok(project)
    }

    /// Resolves a `#<id>` query inside `class_id`. `Ok(None)` means unknown id or
    /// belongs to a different class, so the caller falls back to a normal text search.
    fn direct_pack_in_class(&self, project_id: u32, class_id: u32) -> Result<Option<FlameSearchItem>> {
        let mut project = match self.project(project_id) {
            Ok(project) => project,
            Err(error)
                if error.downcast_ref::<FlameApiError>() == Some(&FlameApiError::NotFound) =>
            {
                return Ok(None);
            }
            Err(error) => return Err(error),
        };
        if project.class_id != Some(class_id) {
            return Ok(None);
        }
        project.description = self.description(project_id)?;
        Ok(Some(project))
    }

    fn description(&self, project_id: u32) -> Result<Option<String>> {
        let description: DataResponse<Option<String>> = self.request(
            self.client
                .get(format!("{}/mods/{project_id}/description", self.api_base)),
            "Load CurseForge project description",
        )?;
        Ok(description.data)
    }

    pub(crate) fn project(&self, project_id: u32) -> Result<FlameSearchItem> {
        let project: DataResponse<FlameSearchItem> = self.request(
            self.client
                .get(format!("{}/mods/{project_id}", self.api_base)),
            "Load CurseForge project",
        )?;
        ensure!(
            project.data.id == project_id,
            "CurseForge returned a different project than requested"
        );
        Ok(project.data)
    }

    pub fn pack_versions(
        &self,
        project_id: u32,
        filters: &FlameFilters,
    ) -> Result<Vec<FlameVersion>> {
        self.project_versions(Some(MODPACK_CLASS_ID), project_id, filters)
    }

    pub fn project_versions(
        &self,
        expected_class: Option<u32>,
        project_id: u32,
        filters: &FlameFilters,
    ) -> Result<Vec<FlameVersion>> {
        let project = self.project(project_id)?;
        if let Some(expected) = expected_class {
            ensure!(
                project.class_id == Some(expected),
                "CurseForge project {project_id} belongs to a different category"
            );
        }
        let mut offset = 0;
        let mut versions = Vec::new();
        loop {
            let page_size = FILE_PAGE_SIZE.min(API_RESULT_LIMIT - offset);
            let request = self
                .client
                .get(format!("{}/mods/{project_id}/files", self.api_base))
                .query(&[("index", offset), ("pageSize", page_size)]);
            let request = match filters.minecraft_version.as_deref() {
                Some(version) if !version.is_empty() => request.query(&[("gameVersion", version)]),
                _ => request,
            };
            let result: DataResponse<Vec<FlameFileMetadata>> =
                self.request(request, "Load CurseForge project versions")?;
            let count = result.data.len();
            for file in result.data {
                ensure!(
                    file.mod_id == project.id,
                    "CurseForge returned project {} for a file belonging to project {}",
                    project.id,
                    file.mod_id
                );
                if let Ok(version) = file.version(&project)
                    && filters.matches_version(&version)
                {
                    versions.push(version);
                }
            }
            let Some(next) = next_page(offset, page_size, count, result.pagination.as_ref()) else {
                break;
            };
            offset = next;
        }
        versions.sort_by(|left, right| right.date_published.cmp(&left.date_published));
        Ok(versions)
    }

    pub fn pack_categories(&self) -> Result<Vec<FlameCategory>> {
        let categories: DataResponse<Vec<FlameCategory>> = self.request(
            self.client
                .get(format!("{}/categories", self.api_base))
                .query(&[("gameId", MINECRAFT_GAME_ID), ("classId", MODPACK_CLASS_ID)]),
            "Load CurseForge modpack categories",
        )?;
        Ok(categories.data)
    }

    pub fn pack_changelog(&self, project_id: u32, file_id: u32) -> Result<String> {
        let response: DataResponse<String> = self.request(
            self.client.get(format!(
                "{}/mods/{project_id}/files/{file_id}/changelog",
                self.api_base
            )),
            "Load CurseForge file changelog",
        )?;
        Ok(response.data)
    }

    pub fn pack_archive(&self, project_id: u32, file_id: u32) -> Result<FlameResolvedFile> {
        self.file_archive(Some(MODPACK_CLASS_ID), project_id, file_id)
    }

    pub(crate) fn match_fingerprints(&self, fingerprints: &[u32]) -> Result<HashMap<u32, FlameFileRef>> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Matches { exact_matches: Vec<FingerprintMatch> }
        #[derive(Deserialize)]
        struct FingerprintMatch { file: MatchedFile }
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct MatchedFile { id: u32, mod_id: u32, file_fingerprint: u32, is_available: bool }

        let result: DataResponse<Matches> = self.request(
            self.client.post(format!("{}/fingerprints/{MINECRAFT_GAME_ID}", self.api_base))
                .json(&json!({ "fingerprints": fingerprints })),
            "Match CurseForge fingerprints",
        )?;
        Ok(result.data.exact_matches.into_iter().filter_map(|entry| {
            let file = entry.file;
            (file.is_available && file.id > 0 && file.mod_id > 0 && fingerprints.contains(&file.file_fingerprint))
                .then_some((file.file_fingerprint, FlameFileRef { project_id: file.mod_id, file_id: file.id, required: true }))
        }).collect())
    }

    pub(crate) fn projects(&self, project_ids: &[u32]) -> Result<HashMap<u32, FlameSearchItem>> {
        let mut projects = HashMap::new();
        for ids in project_ids.chunks(FILE_PAGE_SIZE) {
            let result: DataResponse<Vec<FlameSearchItem>> = self.request(
                self.client.post(format!("{}/mods", self.api_base))
                    .json(&json!({"modIds": ids})),
                "Resolve CurseForge pack projects",
            )?;
            projects.extend(result.data.into_iter().map(|project| (project.id, project)));
        }
        Ok(projects)
    }

    pub fn file_archive(
        &self,
        expected_class: Option<u32>,
        project_id: u32,
        file_id: u32,
    ) -> Result<FlameResolvedFile> {
        let project = self.project(project_id)?;
        if let Some(expected) = expected_class {
            ensure!(
                project.class_id == Some(expected),
                "The CurseForge link belongs to a different resource category"
            );
        }
        self.linked_file_metadata(project_id, file_id)?.resolve(&project)
    }

    pub(crate) fn linked_version(&self, project_id: u32, file_id: u32) -> Result<(FlameSearchItem, FlameVersion)> {
        let project = self.project(project_id)?;
        let version = self.linked_file_metadata(project_id, file_id)?.version(&project)?;
        Ok((project, version))
    }

    fn linked_file_metadata(&self, project_id: u32, file_id: u32) -> Result<FlameFileMetadata> {
        let response: DataResponse<FlameFileMetadata> = self.request(
            self.client.get(format!(
                "{}/mods/{project_id}/files/{file_id}",
                self.api_base
            )),
            "Load CurseForge archive",
        )?;
        ensure!(
            response.data.id == file_id,
            "CurseForge returned a different file than requested"
        );
        Ok(response.data)
    }

    pub fn resolve_pack_files(&self, files: &[FlameFileRef]) -> Result<Vec<FlameResolvedFile>> {
        self.resolve_files(files, |file, project| file.resolve_for(project, true))
    }

    pub(crate) fn resolve_installed_versions(&self, files: &[FlameFileRef]) -> Result<Vec<FlameVersion>> {
        self.resolve_files(files, FlameFileMetadata::version)
    }

    fn resolve_files<T>(
        &self,
        files: &[FlameFileRef],
        resolve: fn(&FlameFileMetadata, &FlameSearchItem) -> Result<T>,
    ) -> Result<Vec<T>> {
        if files.is_empty() {
            return Ok(Vec::new());
        }
        let file_ids: Vec<_> = files
            .iter()
            .map(|file| file.file_id)
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let project_ids: Vec<_> = files
            .iter()
            .map(|file| file.project_id)
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let mut resolved_files = HashMap::new();
        for ids in file_ids.chunks(FILE_PAGE_SIZE) {
            let result: DataResponse<Vec<FlameFileMetadata>> = self.request(
                self.client
                    .post(format!("{}/mods/files", self.api_base))
                    .json(&json!({"fileIds": ids})),
                "Resolve CurseForge pack files",
            )?;
            resolved_files.extend(result.data.into_iter().map(|file| (file.id, file)));
        }
        for reference in files {
            ensure!(
                resolved_files
                    .get(&reference.file_id)
                    .is_some_and(|file| file.mod_id == reference.project_id),
                FlameApiError::MissingFile {
                    project_id: reference.project_id,
                    file_id: reference.file_id
                }
            );
        }
        let resolved_projects = self.projects(&project_ids)?;
        files
            .iter()
            .map(|reference| {
                let project = resolved_projects.get(&reference.project_id).ok_or(
                    FlameApiError::MissingProject {
                        project_id: reference.project_id,
                    },
                )?;
                resolve(&resolved_files[&reference.file_id], project)
            })
            .collect()
    }

    pub fn class_categories(&self, class_id: u32) -> Result<Vec<FlameCategory>> {
        let categories: DataResponse<Vec<FlameCategory>> = self.request(
            self.client
                .get(format!("{}/categories", self.api_base))
                .query(&[("gameId", MINECRAFT_GAME_ID), ("classId", class_id)]),
            "Load CurseForge categories",
        )?;
        Ok(categories.data)
    }

    fn request<T: DeserializeOwned>(&self, request: RequestBuilder, action: &str) -> Result<T> {
        use crate::system::http_cache::{self, Family, CATALOG_MODE};
        let request = request
            .header("x-api-key", self.api_key.clone())
            .header(header::ACCEPT, "application/json");
        http_cache::request(Family::CurseForge, request, MAX_API_BODY_BYTES, CATALOG_MODE, None,
            check_response, |body| serde_json::from_slice(body).with_context(|| format!("Parse response for {action}")),
        ).with_context(|| action.to_owned())
    }
}

fn check_response(response: &Response) -> Result<()> {
    let status = response.status();
    if status.is_success() {
        return Ok(());
    }
    let error = match status {
        StatusCode::UNAUTHORIZED => FlameApiError::Unauthorized,
        StatusCode::FORBIDDEN => FlameApiError::Forbidden,
        StatusCode::NOT_FOUND => FlameApiError::NotFound,
        StatusCode::TOO_MANY_REQUESTS => FlameApiError::RateLimited {
            retry_after_seconds: super::parse_retry_after(response.headers()),
        },
        status => FlameApiError::UnexpectedStatus(status),
    };
    Err(error.into())
}

struct FlameVerifyWriter<W, F> {
    inner: W,
    secondary_md5: Option<Md5>,
    written: u64,
    expected_size: u64,
    on_progress: F,
}

impl<W: Write, F: FnMut(u64, u64)> Write for FlameVerifyWriter<W, F> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let count = self.inner.write(buf)?;
        if let Some(md5) = self.secondary_md5.as_mut() {
            md5.update(&buf[..count]);
        }
        self.written = self.written.saturating_add(count as u64);
        (self.on_progress)(self.written, self.expected_size);
        Ok(count)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

/// Match blocked files only. Keep the CurseForge name, length, and hashes for final verification.
pub(crate) fn resolve_modrinth_fallback(files: &mut [FlameResolvedFile], enabled: bool, cancelled: &AtomicBool) {
    if !enabled || cancelled.load(Ordering::Relaxed) {
        return;
    }
    let mut hashes: Vec<_> = files.iter()
        .filter(|file| file.download_url.is_none() && verify_hash_metadata(file).is_ok())
        .filter_map(|file| file.sha1.as_ref().map(|hash| hash.to_ascii_lowercase()))
        .collect();
    hashes.sort_unstable();
    hashes.dedup();
    for batch in hashes.chunks(100) {
        if cancelled.load(Ordering::Relaxed) { return; }
        let Ok(matches) = crate::modrinth::find_curseforge_alternatives(batch, cancelled) else {
            // A failed optional lookup must still lead to the manual download dialog.
            continue;
        };
        for file in files.iter_mut().filter(|file| file.download_url.is_none()) {
            let Some(hash) = &file.sha1 else { continue };
            if let Some(urls) = matches.get(&hash.to_ascii_lowercase()) {
                file.download_url = urls.iter().find(|raw| {
                    Url::parse(raw).is_ok_and(|url| crate::modrinth::is_pack_cdn(&url))
                }).cloned();
            }
        }
    }
}

#[cfg(test)]
pub fn download_file(
    metadata: &FlameResolvedFile,
    cancelled: &AtomicBool,
    progress: impl FnMut(u64, u64),
) -> Result<File> {
    download_file_with_progress(metadata, cancelled, None, progress)
}

pub(crate) fn download_file_with_progress(
    metadata: &FlameResolvedFile,
    cancelled: &AtomicBool,
    task_progress: Option<&Arc<TaskProgress>>,
    progress: impl FnMut(u64, u64),
) -> Result<File> {
    check_cancelled(Some(cancelled))?;
    ensure!(
        !task_progress.is_some_and(|p| p.is_cancelled()),
        "CurseForge file transfer cancelled"
    );
    verify_hash_metadata(metadata)?;
    let path = metadata
        .download_url
        .as_deref()
        .ok_or(FlameApiError::BlockedDownload {
            project_id: metadata.project_id,
            file_id: metadata.file_id,
        })?;
    let url = Url::parse(path).context("CurseForge returned an invalid file URL")?;
    let step = task_progress.map(|p| {
        p.set_status_if_empty("Downloading modpack...");
        p.begin_step(format!(
            "Requesting {}",
            truncate_url_human_friendly(&url, 80, false)
        ))
    });
    let result = match download_file_inner(
        metadata,
        None,
        cancelled,
        task_progress,
        step.as_ref(),
        progress,
    ) {
        Ok(StagedFlameDownload::File(file)) => Ok(file),
        Ok(StagedFlameDownload::Path(_)) => unreachable!(),
        Err(err) => Err(anyhow::Error::from(err)),
    };
    match (step, &result) {
        (Some(step), Ok(_)) => step.finish_ok(),
        (Some(step), Err(_)) => step.finish_err(),
        (None, _) => {}
    }
    result
}

pub(crate) fn download_file_for_job(
    metadata: &FlameResolvedFile,
    stage_dir: &Path,
    cancelled: &AtomicBool,
    step: Option<&TaskStepHandle>,
) -> std::result::Result<tempfile::TempPath, TransferError> {
    match download_file_inner(metadata, Some(stage_dir), cancelled, None, step, |_, _| {})? {
        StagedFlameDownload::Path(path) => Ok(path),
        StagedFlameDownload::File(_) => unreachable!(),
    }
}

enum StagedFlameDownload {
    File(File),
    Path(tempfile::TempPath),
}

enum FlameTargetWriter {
    File(File),
    Named(tempfile::NamedTempFile),
}

impl Write for FlameTargetWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Self::File(file) => file.write(buf),
            Self::Named(named) => named.write(buf),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self {
            Self::File(file) => file.flush(),
            Self::Named(named) => named.flush(),
        }
    }
}

fn download_file_inner(
    metadata: &FlameResolvedFile,
    stage_dir: Option<&Path>,
    cancelled: &AtomicBool,
    task_progress: Option<&Arc<TaskProgress>>,
    step: Option<&TaskStepHandle>,
    mut progress: impl FnMut(u64, u64),
) -> std::result::Result<StagedFlameDownload, TransferError> {
    let is_cancelled = || {
        cancelled.load(Ordering::Relaxed)
            || task_progress.is_some_and(|p| p.is_cancelled())
            || step.is_some_and(|s| s.is_cancelled())
    };
    if is_cancelled() {
        return Err(TransferError::cancelled(None));
    }
    verify_hash_metadata(metadata).map_err(|err| TransferError::from_anyhow(None, err))?;
    let path = metadata
        .download_url
        .as_deref()
        .ok_or_else(|| {
            TransferError::from_anyhow(
                None,
                FlameApiError::BlockedDownload {
                    project_id: metadata.project_id,
                    file_id: metadata.file_id,
                }
                .into(),
            )
        })?;
    let url = Url::parse(path)
        .context("CurseForge returned an invalid file URL")
        .map_err(|err| TransferError::from_anyhow(None, err))?;
    let client = if is_https_origin(&url, FORGECDN_ORIGINS) {
        cdn_client(Cdn::Files)
    } else if metadata.sha1.is_some() && crate::modrinth::is_pack_cdn(&url) {
        crate::modrinth::pack_cdn_client_for_url(&url).map(Arc::new)
    } else {
        return Err(TransferError::new(
            Some(&url),
            "CurseForge file URL is outside the download origin",
        ));
    }.map_err(|err| TransferError::from_anyhow(Some(&url), err))?;
    let response = client
        .get(url.clone())
        .send()
        .map_err(|err| TransferError::from_reqwest(Some(&url), err))?;
    let status = response.status();
    if !status.is_success() {
        let retry_after = if status == StatusCode::TOO_MANY_REQUESTS {
            response
                .headers()
                .get(header::RETRY_AFTER)
                .and_then(|v| v.to_str().ok())
                .and_then(http::parse_retry_after)
        } else {
            None
        };
        return Err(TransferError::from_http_status(
            Some(&url),
            status,
            retry_after,
        ));
    }
    if response
        .content_length()
        .is_some_and(|size| size != metadata.size)
    {
        return Err(TransferError::new(
            Some(&url),
            "CurseForge download reported a different file size",
        ));
    }
    let mut downloaded = match stage_dir {
        Some(dir) => FlameTargetWriter::Named(
            tempfile::NamedTempFile::new_in(dir)
                .context("Create staged CurseForge file")
                .map_err(|err| TransferError::from_anyhow(Some(&url), err))?,
        ),
        None => FlameTargetWriter::File(
            tempfile::tempfile()
                .context("Create temporary CurseForge file")
                .map_err(|err| TransferError::from_anyhow(Some(&url), err))?,
        ),
    };
    progress(0, metadata.size);
    let (primary_hash, secondary_md5) = match (metadata.sha1.as_deref(), metadata.md5.as_deref()) {
        (Some(sha1), secondary) => (
            Some(ExpectedHash {
                kind: DigestKind::Sha1,
                hex: sha1,
            }),
            secondary.map(|expected| (Md5::new(), expected)),
        ),
        (None, Some(md5)) => (
            Some(ExpectedHash {
                kind: DigestKind::Md5,
                hex: md5,
            }),
            None,
        ),
        (None, None) => (None, None),
    };
    let (md5_hasher, md5_expected) = match secondary_md5 {
        Some((h, e)) => (Some(h), Some(e)),
        None => (None, None),
    };
    let mut writer = FlameVerifyWriter {
        inner: http::buffered_download_writer(&mut downloaded, Some(metadata.size)),
        secondary_md5: md5_hasher,
        written: 0,
        expected_size: metadata.size,
        on_progress: progress,
    };
    http::stream_to_writer(
        response,
        &mut writer,
        metadata.size,
        Some(metadata.size),
        primary_hash,
        Some(cancelled),
        step,
    )
    .map_err(|err| TransferError::from_anyhow(Some(&url), err))?;
    if is_cancelled() {
        return Err(TransferError::cancelled(Some(&url)));
    }
    if let (Some(md5), Some(expected)) = (writer.secondary_md5.take(), md5_expected)
        && !format!("{:x}", md5.finalize()).eq_ignore_ascii_case(expected)
    {
        return Err(TransferError::new(
            Some(&url),
            "CurseForge file MD5 does not match provider metadata",
        ));
    }
    writer
        .flush()
        .map_err(|err| TransferError::from_anyhow(Some(&url), err.into()))?;
    drop(writer);
    match downloaded {
        FlameTargetWriter::File(mut file) => {
            file.rewind()
                .map_err(|err| TransferError::from_anyhow(Some(&url), err.into()))?;
            Ok(StagedFlameDownload::File(file))
        }
        FlameTargetWriter::Named(named) => Ok(StagedFlameDownload::Path(named.into_temp_path())),
    }
}

pub fn verify_file(
    metadata: &FlameResolvedFile,
    file: &mut File,
    cancelled: Option<&AtomicBool>,
) -> Result<()> {
    verify_hash_metadata(metadata)?;
    file.rewind()?;
    copy_verified(&mut *file, io::sink(), metadata, cancelled, |_| {})?;
    file.rewind()?;
    Ok(())
}

fn verify_hash_metadata(metadata: &FlameResolvedFile) -> Result<()> {
    let valid = |hash: &str, length| {
        hash.len() == length && hash.bytes().all(|digit| digit.is_ascii_hexdigit())
    };
    ensure!(
        metadata.size > 0,
        "CurseForge did not supply a valid file length"
    );
    ensure!(
        metadata.sha1.as_deref().is_none_or(|hash| valid(hash, 40))
            && metadata.md5.as_deref().is_none_or(|hash| valid(hash, 32)),
        "CurseForge did not supply valid file hashes"
    );
    Ok(())
}

fn copy_verified(
    mut source: impl Read,
    mut destination: impl Write,
    metadata: &FlameResolvedFile,
    cancelled: Option<&AtomicBool>,
    mut progress: impl FnMut(u64),
) -> Result<()> {
    let mut sha1 = metadata.sha1.as_ref().map(|_| Sha1::new());
    let mut md5 = metadata.md5.as_ref().map(|_| Md5::new());
    let mut buffer = [0_u8; COPY_BUFFER_BYTES];
    let mut size = 0_u64;
    loop {
        check_cancelled(cancelled)?;
        progress(size);
        let read = match source.read(&mut buffer) {
            Ok(0) => break,
            Ok(n) => n,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error.into()),
        };
        size = size
            .checked_add(read as u64)
            .context("CurseForge file size overflow")?;
        ensure!(
            size <= metadata.size,
            "CurseForge file exceeds its declared size"
        );
        let bytes = &buffer[..read];
        if let Some(sha1) = &mut sha1 {
            sha1.update(bytes);
        }
        if let Some(md5) = &mut md5 {
            md5.update(bytes);
        }
        destination.write_all(bytes)?;
    }
    check_cancelled(cancelled)?;
    ensure!(
        size == metadata.size,
        "CurseForge file size does not match provider metadata"
    );
    if let Some((sha1, expected)) = sha1.zip(metadata.sha1.as_deref()) {
        ensure!(
            format!("{:x}", sha1.finalize()).eq_ignore_ascii_case(expected),
            "CurseForge file SHA-1 does not match provider metadata"
        );
    }
    if let Some((md5, expected)) = md5.zip(metadata.md5.as_deref()) {
        ensure!(
            format!("{:x}", md5.finalize()).eq_ignore_ascii_case(expected),
            "CurseForge file MD5 does not match provider metadata"
        );
    }
    Ok(())
}

fn check_cancelled(cancelled: Option<&AtomicBool>) -> Result<()> {
    ensure!(
        !cancelled.is_some_and(|flag| flag.load(Ordering::Relaxed)),
        "CurseForge file transfer cancelled"
    );
    Ok(())
}

pub fn pack_icon(url: &str) -> Result<image::RgbaImage> {
    let url = Url::parse(url).context("CurseForge returned an invalid pack icon URL")?;
    ensure!(
        is_https_origin(&url, FORGECDN_ORIGINS),
        "CurseForge pack icon URL is outside the download origin"
    );
    let request = cdn_client(Cdn::Artwork)?
        .get(url)
        .timeout(Duration::from_secs(15));
    use crate::system::http_cache::{self, Family, ARTWORK_MODE};
    http_cache::request(Family::CurseForge, request, MAX_ICON_BYTES, ARTWORK_MODE, None,
        http_cache::success, |bytes| decode_icon(bytes),
    ).context("Download CurseForge pack icon")
}

fn decode_icon(source: impl Read) -> Result<image::RgbaImage> {
    let bytes = read_limited(source, MAX_ICON_BYTES)?
        .context("CurseForge pack icon exceeds the download size limit")?;
    let mut reader = image::ImageReader::new(Cursor::new(bytes)).with_guessed_format()?;
    ensure!(
        matches!(
            reader.format(),
            Some(
                image::ImageFormat::Png
                    | image::ImageFormat::Jpeg
                    | image::ImageFormat::WebP
                    | image::ImageFormat::Gif
                    | image::ImageFormat::Ico
            )
        ),
        "Unsupported CurseForge pack icon format"
    );
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_ICON_DIMENSION);
    limits.max_image_height = Some(MAX_ICON_DIMENSION);
    limits.max_alloc = Some(64 * 1024 * 1024);
    reader.limits(limits);
    Ok(reader
        .decode()
        .context("Decode CurseForge pack icon")?
        .into_rgba8())
}

/// Reads at most `limit` bytes. `Ok(None)` means the source held more than that,
/// so callers never buffer an attacker-controlled amount of data.
fn read_limited(source: impl Read, limit: u64) -> io::Result<Option<Vec<u8>>> {
    let mut bytes = Vec::new();
    source
        .take(limit.saturating_add(1))
        .read_to_end(&mut bytes)?;
    Ok((bytes.len() as u64 <= limit).then_some(bytes))
}

fn is_https_origin(url: &Url, origins: &[&str]) -> bool {
    url.scheme() == "https"
        && url.host_str().is_some_and(|host| origins.contains(&host))
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
}

#[derive(Clone, Copy)]
enum Cdn {
    Files,
    Artwork,
}

impl Cdn {
    fn origins(self) -> &'static [&'static str] {
        let _ = self;
        FORGECDN_ORIGINS
    }
}

/// One shared client per CDN. A blocking `reqwest` client owns a worker thread,
/// a TLS config and a connection pool, so building one per download or per icon
/// churns threads and sockets and never reuses connections.
fn cdn_client(cdn: Cdn) -> Result<Arc<Client>> {
    static FILES: crate::system::http::DynamicClientCache =
        crate::system::http::DynamicClientCache::new();
    static ARTWORK: crate::system::http::DynamicClientCache =
        crate::system::http::DynamicClientCache::new();
    let cell = match cdn {
        Cdn::Files => &FILES,
        Cdn::Artwork => &ARTWORK,
    };
    cell.get_or_init(|| build_cdn_client(cdn))
}

fn build_cdn_client(cdn: Cdn) -> Result<Client> {
    let origins = cdn.origins();
    let builder = match cdn {
        Cdn::Files => http::download_client_builder()?,
        Cdn::Artwork => client_builder()?,
    };
    builder
        .https_only(true)
        .redirect(redirect::Policy::custom(move |attempt| {
            if attempt.previous().len() >= 5 || !is_https_origin(attempt.url(), origins) {
                attempt.error(
                    "CurseForge redirect left the download origin or exceeded the redirect limit",
                )
            } else {
                attempt.follow()
            }
        }))
        .build()
        .context("Set up the CurseForge CDN client")
}

fn client_builder() -> Result<ClientBuilder> {
    crate::system::http::client_builder(
        crate::system::http::configured_timeout().max(Duration::from_secs(30)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::net::TcpListener;
    use std::thread::{self, JoinHandle};

    struct RecordedRequest {
        method: String,
        url: Url,
        body: Option<serde_json::Value>,
    }

    fn mock_api(
        replies: Vec<(&'static str, &'static str, serde_json::Value)>,
    ) -> (CurseForgeClient, JoinHandle<Vec<RecordedRequest>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}/v1", listener.local_addr().unwrap());
        let worker = thread::spawn(move || {
            replies
                .into_iter()
                .map(|(status, headers, body)| {
                    let (mut stream, _) = listener.accept().unwrap();
                    stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
                    let mut request = BufReader::new(&mut stream);
                    let mut line = String::new();
                    request.read_line(&mut line).unwrap();
                    let mut request_line = line.split_whitespace();
                    let method = request_line.next().unwrap().to_owned();
                    let target = request_line.next().unwrap();
                    let url = Url::parse(&format!("http://localhost{target}")).unwrap();
                    let mut length = 0;
                    let mut authenticated = false;
                    loop {
                        line.clear();
                        if request.read_line(&mut line).unwrap() == 0 || line.trim().is_empty() {
                            break;
                        }
                        if let Some((key, value)) = line.split_once(':') {
                            if key.eq_ignore_ascii_case("content-length") {
                                length = value.trim().parse().unwrap();
                            }
                            if key.eq_ignore_ascii_case("x-api-key") {
                                authenticated = value.trim() == "fixture-credential";
                            }
                        }
                    }
                    assert!(authenticated);
                    let request_body = if length > 0 {
                        let mut bytes = vec![0; length];
                        request.read_exact(&mut bytes).unwrap();
                        Some(serde_json::from_slice(&bytes).unwrap())
                    } else {
                        None
                    };
                    let body = body.to_string();
                    write!(
                        stream,
                        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n{headers}\r\n{body}",
                        body.len()
                    )
                    .unwrap();
                    RecordedRequest { method, url, body: request_body }
                })
                .collect()
        });
        let client = CurseForgeClient::with_builder(
            "fixture-credential",
            &origin,
            crate::system::http::direct_test_client_builder(Duration::from_secs(5)),
        )
        .unwrap();
        (client, worker)
    }

    fn project(id: u32, class: u32, allows_distribution: bool) -> serde_json::Value {
        json!({
            "id": id,
            "classId": class,
            "name": format!("Project {id}"),
            "slug": format!("project-{id}"),
            "summary": "Pack summary",
            "authors": [{"name":"A creator","url":"https://www.curseforge.com/members/creator"}],
            "links": {"websiteUrl": format!("https://www.curseforge.com/minecraft/mc-mods/project-{id}")},
            "logo": {"thumbnailUrl": "https://media.forgecdn.net/example.png"},
            "allowModDistribution": allows_distribution
        })
    }

    fn file(id: u32, project_id: u32, url: Option<&str>) -> serde_json::Value {
        json!({
            "id": id,
            "modId": project_id,
            "fileName": format!("file-{id}.zip"),
            "displayName": "Pack title",
            "fileDate": format!("2026-11-{id:02}T00:00:00Z"),
            "fileLength": 12,
            "releaseType": 1,
            "gameVersions": ["Forge", "1.21.1", "Client"],
            "hashes": [{"algo":1,"value":"0".repeat(40)}, {"algo":2,"value":"1".repeat(32)}],
            "downloadUrl": url
        })
    }

    #[test]
    fn search_queries_encode_filters_and_support_numeric_lookup() -> Result<()> {
        let items: Vec<_> = (1..=25)
            .map(|id| project(id, MODPACK_CLASS_ID, true))
            .collect();
        let (client, requests) = mock_api(vec![
            (
                "200 OK",
                "",
                json!({"data":items,"pagination":{"totalCount":26}}),
            ),
            (
                "200 OK",
                "",
                json!({"data":[project(26, MODPACK_CLASS_ID, true)],"pagination":{"totalCount":26}}),
            ),
            (
                "200 OK",
                "",
                json!({"data":project(26, MODPACK_CLASS_ID, true)}),
            ),
            ("200 OK", "", json!({"data":"<p>Pack description</p>"})),
            ("404 Not Found", "", json!({})),
            ("200 OK", "", json!({"data":[]})),
            ("200 OK", "", json!({"data":[{"id":5,"name":"Technology"}]})),
        ]);
        let filters = FlameFilters {
            loaders: vec!["fabric".into(), "neoforge".into()],
            minecraft_version: Some("1.21.1".into()),
            categories: vec![5, 9],
            release_types: vec![],
        };
        let query = "world & + 日本語";
        let first = client.search_packs(query, FlameSort::Downloads, &filters, 0)?;
        assert_eq!(first.total, 26);
        assert_eq!(first.next_offset, Some(25));
        let second = client.search_packs(
            query,
            FlameSort::Downloads,
            &filters,
            first.next_offset.unwrap(),
        )?;
        assert_eq!(second.packs[0].id, 26);
        assert_eq!(second.next_offset, None);
        let direct =
            client.search_packs("#26", FlameSort::Featured, &FlameFilters::default(), 0)?;
        assert!(direct.direct_match);
        assert_eq!(
            direct.packs[0].description.as_deref(),
            Some("<p>Pack description</p>")
        );
        assert_eq!(direct.packs[0].authors[0].name, "A creator");
        let missing =
            client.search_packs("#999", FlameSort::Featured, &FlameFilters::default(), 0)?;
        assert!(!missing.direct_match);
        assert!(missing.packs.is_empty());
        assert_eq!(client.pack_categories()?[0].id, 5);

        let requests = requests.join().unwrap();
        for (request, offset) in requests.iter().take(2).zip(["0", "25"]) {
            assert_eq!(request.method, "GET");
            assert_eq!(request.url.path(), "/v1/mods/search");
            let query_pairs: HashMap<_, _> = request.url.query_pairs().collect();
            assert_eq!(query_pairs["gameId"], "432");
            assert_eq!(query_pairs["classId"], "4471");
            assert_eq!(query_pairs["index"], offset);
            assert_eq!(query_pairs["pageSize"], "25");
            assert_eq!(query_pairs["sortOrder"], "desc");
            assert_eq!(query_pairs["sortField"], "6");
            assert_eq!(query_pairs["searchFilter"], query);
            assert_eq!(query_pairs["modLoaderTypes"], "[6,4]");
            assert_eq!(query_pairs["categoryIds"], "[5,9]");
            assert_eq!(query_pairs["gameVersion"], "1.21.1");
        }
        assert_eq!(requests[2].url.path(), "/v1/mods/26");
        assert_eq!(requests[3].url.path(), "/v1/mods/26/description");
        assert_eq!(requests[4].url.path(), "/v1/mods/999");
        assert_eq!(
            requests[5]
                .url
                .query_pairs()
                .find(|(key, _)| key == "searchFilter")
                .unwrap()
                .1,
            "#999"
        );
        assert_eq!(requests[6].url.path(), "/v1/categories");
        assert_eq!(requests[6].url.query(), Some("gameId=432&classId=4471"));
        Ok(())
    }

    #[test]
    fn linked_resource_versions_keep_file_identity_and_distributor_permissions() -> Result<()> {
        let file = json!({
            "id": 9, "modId": 7, "displayName": "Linked resource", "fileName": "example.jar",
            "fileLength": 10, "downloadUrl": "https://edge.forgecdn.net/files/example.jar",
            "gameVersions": ["1.21.1", "Fabric"], "releaseType": 1,
        });
        let (client, requests) = mock_api(vec![
            ("200 OK", "", json!({"data":{"id":7,"name":"Example","classId":6,"allowModDistribution":true}})),
            ("200 OK", "", json!({"data": file.clone()})),
            ("200 OK", "", json!({"data":{"id":7,"name":"Example","classId":6,"allowModDistribution":false}})),
            ("200 OK", "", json!({"data":file})),
        ]);
        let (project, allowed) = client.linked_version(7, 9)?;
        assert_eq!(project.class_id, Some(MOD_CLASS_ID));
        assert_eq!(allowed.archive.file_name, "example.jar");
        assert!(allowed.archive.download_url.is_some());
        assert_eq!(allowed.loaders, ["fabric"]);
        let (_, blocked) = client.linked_version(7, 9)?;
        assert!(blocked.archive.download_url.is_none());
        let requests = requests.join().unwrap();
        assert_eq!(requests[0].url.path(), "/v1/mods/7");
        assert_eq!(requests[1].url.path(), "/v1/mods/7/files/9");
        Ok(())
    }

    #[test]
    fn version_pages_filter_and_sort_while_preserving_blocked_metadata() -> Result<()> {
        let download = Some("https://edge.forgecdn.net/files/test/file.zip");
        let mut other_loader = file(3, 1, download);
        other_loader["gameVersions"] = json!(["Fabric", "1.21.1"]);
        let (client, requests) = mock_api(vec![
            (
                "200 OK",
                "",
                json!({"data":project(1, MODPACK_CLASS_ID, true)}),
            ),
            (
                "200 OK",
                "",
                json!({"data":[file(2,1,download), other_loader],"pagination":{"totalCount":3}}),
            ),
            (
                "200 OK",
                "",
                json!({"data":[file(4,1,None)],"pagination":{"totalCount":3}}),
            ),
        ]);
        let filters = FlameFilters {
            minecraft_version: Some("1.21.1".into()),
            loaders: vec!["forge".into()],
            release_types: vec!["release".into()],
            ..Default::default()
        };
        let versions = client.pack_versions(1, &filters)?;
        assert_eq!(
            versions
                .iter()
                .map(|version| version.id)
                .collect::<Vec<_>>(),
            [4, 2]
        );
        assert!(versions[0].archive.download_url.is_none());
        assert_eq!(versions[1].archive.download_url.as_deref(), download);
        assert_eq!(
            versions[1].display_name(),
            "Pack title for 1.21.1 [Release]"
        );
        let requests = requests.join().unwrap();
        assert_eq!(requests[1].url.query(), Some("index=0&pageSize=50&gameVersion=1.21.1"));
        assert_eq!(requests[2].url.query(), Some("index=2&pageSize=50&gameVersion=1.21.1"));
        Ok(())
    }

    #[test]
    fn manifest_resolution_checks_identity_and_distribution_permissions() -> Result<()> {
        let reference = |project_id, file_id| FlameFileRef {
            project_id,
            file_id,
            required: true,
        };
        let download = Some("https://edge.forgecdn.net/files/test/file.zip");
        let (client, requests) = mock_api(vec![
            (
                "200 OK",
                "",
                json!({"data":[file(3, 6, None), file(2, 8, download), file(1, 9, download)]}),
            ),
            (
                "200 OK",
                "",
                json!({"data":[project(6, 6, true), project(8, 6, false), project(9, 17, true)]}),
            ),
            ("200 OK", "", json!({"data":[file(4, 99, download)]})),
            ("200 OK", "", json!({"data":[file(4, 9, download)]})),
            ("200 OK", "", json!({"data":[]})),
        ]);
        let files =
            client.resolve_pack_files(&[reference(9, 1), reference(8, 2), reference(6, 3)])?;
        assert_eq!(files[0].target_folder, "saves");
        assert_eq!(files[0].download_url.as_deref(), download);
        assert_eq!(files[1].target_folder, "mods");
        assert!(files[1].download_url.is_none());
        assert!(files[2].download_url.is_none());
        assert_eq!(
            files[1].browser_download_url.as_deref(),
            Some("https://www.curseforge.com/minecraft/mc-mods/project-8/download/2")
        );
        assert_eq!(files[1].sha1.as_deref(), Some("0".repeat(40).as_str()));
        assert_eq!(files[1].md5.as_deref(), Some("1".repeat(32).as_str()));
        let wrong_file = client.resolve_pack_files(&[reference(9, 4)]).unwrap_err();
        assert_eq!(
            wrong_file.downcast_ref::<FlameApiError>(),
            Some(&FlameApiError::MissingFile {
                project_id: 9,
                file_id: 4
            })
        );
        let missing_project = client.resolve_pack_files(&[reference(9, 4)]).unwrap_err();
        assert_eq!(
            missing_project.downcast_ref::<FlameApiError>(),
            Some(&FlameApiError::MissingProject { project_id: 9 })
        );
        let requests = requests.join().unwrap();
        assert_eq!(requests[0].url.path(), "/v1/mods/files");
        assert_eq!(requests[0].method, "POST");
        assert_eq!(requests[0].body, Some(json!({"fileIds":[1,2,3]})));
        assert_eq!(requests[1].url.path(), "/v1/mods");
        assert_eq!(requests[1].body, Some(json!({"modIds":[6,8,9]})));
        Ok(())
    }

    #[test]
    fn distinguishes_credentials_missing_and_api_statuses() {
        let missing = CurseForgeClient::new(" ").err().unwrap();
        assert_eq!(
            missing.downcast_ref::<FlameApiError>(),
            Some(&FlameApiError::MissingCredential)
        );
        let invalid = CurseForgeClient::new("test\r\ninvalid").err().unwrap();
        assert_eq!(
            invalid.downcast_ref::<FlameApiError>(),
            Some(&FlameApiError::InvalidCredential)
        );
        let (client, requests) = mock_api(vec![
            ("401 Unauthorized", "", json!({})),
            ("403 Forbidden", "", json!({})),
            ("404 Not Found", "", json!({})),
            ("429 Too Many Requests", "Retry-After: 17\r\n", json!({})),
            (
                "302 Found",
                "Location: https://example.invalid/\r\n",
                json!({}),
            ),
        ]);
        let statuses = [
            FlameApiError::Unauthorized,
            FlameApiError::Forbidden,
            FlameApiError::NotFound,
            FlameApiError::RateLimited {
                retry_after_seconds: Some(17),
            },
            FlameApiError::UnexpectedStatus(StatusCode::FOUND),
        ];
        for expected in statuses {
            let error = client.pack_categories().unwrap_err();
            assert_eq!(error.downcast_ref::<FlameApiError>(), Some(&expected));
            assert!(!format!("{error:#}").contains("fixture-credential"));
        }
        assert_eq!(requests.join().unwrap().len(), 5);
    }

    #[test]
    fn blocked_mod_fallback_obeys_preference_and_matches_exact_file() -> Result<()> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let api = format!("http://{}", listener.local_addr()?);
        let _env = crate::build_config::EnvVarGuard::set("PRISM_MODRINTH_API_URL", &api);
        let bytes = b"test mod archive";
        let hash = format!("{:x}", Sha1::digest(bytes));
        let other = "0".repeat(40);
        let blocked = FlameResolvedFile {
            project_id: 1, project_class_id: None, file_id: 2, file_name: "mod.jar".into(),
            target_folder: "mods".into(), size: bytes.len() as u64, sha1: Some(hash.clone()),
            md5: None, download_url: None, browser_download_url: None,
        };
        let mut files = vec![blocked.clone(); 4];
        files[1].sha1 = Some(other.clone());
        files[2].sha1 = None;
        files[3].download_url = Some("https://edge.forgecdn.net/direct.jar".into());
        let cancelled = AtomicBool::new(false);
        let url = format!("{api}/match.jar");
        let reply = json!({
            (&hash): {"files": [
                {"url": format!("{api}/wrong.jar"), "hashes": {"sha1": &other}},
                {"url": "https://cdn.modrinth.com.invalid/bad.jar", "hashes": {"sha1": &hash}},
                {"url": &url, "hashes": {"sha1": &hash}}
            ]},
            (&other): {"files": [{"url": &url, "hashes": {"sha1": &hash}}]}
        }).to_string();
        let server = thread::spawn(move || -> Result<()> {
            for (prefix, body) in [("POST /version_files ", reply.as_bytes()), ("GET /match.jar ", bytes.as_slice())] {
                let (mut stream, _) = listener.accept()?;
                stream.set_read_timeout(Some(Duration::from_secs(5)))?;
                let mut request = BufReader::new(&mut stream);
                let mut line = String::new();
                request.read_line(&mut line)?;
                assert!(line.starts_with(prefix));
                let mut size = 0_usize;
                loop {
                    line.clear();
                    if request.read_line(&mut line)? == 0 || line == "\r\n" { break; }
                    if let Some(len) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        size = len.trim().parse()?;
                    }
                }
                if prefix.starts_with("POST") {
                    let mut data = vec![0; size];
                    request.read_exact(&mut data)?;
                    let query: serde_json::Value = serde_json::from_slice(&data)?;
                    assert_eq!(query, json!({"hashes":[other, hash], "algorithm":"sha1"}));
                }
                write!(stream, "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {}\r\n\r\n", body.len())?;
                stream.write_all(body)?;
            }
            Ok(())
        });
        resolve_modrinth_fallback(&mut files, false, &cancelled);
        assert!(files[0].download_url.is_none());
        resolve_modrinth_fallback(&mut files, true, &cancelled);
        assert_eq!(files[0].download_url.as_deref(), Some(url.as_str()));
        assert!(files[1].download_url.is_none() && files[2].download_url.is_none());
        assert_eq!(files[3].download_url.as_deref(), Some("https://edge.forgecdn.net/direct.jar"));
        let mut actual = Vec::new();
        download_file(&files[0], &cancelled, |_, _| {})?.read_to_end(&mut actual)?;
        assert_eq!(actual, bytes);
        server.join().unwrap()?;
        resolve_modrinth_fallback(std::slice::from_mut(&mut files[1]), true, &cancelled);
        assert!(files[1].download_url.is_none());
        Ok(())
    }

    #[test]
    fn verifies_download_size_hashes_and_manual_file_position() -> Result<()> {
        let bytes = b"content";
        let mut metadata = FlameResolvedFile {
            project_id: 1,
            project_class_id: None,
            file_id: 2,
            file_name: "content.zip".into(),
            target_folder: "mods".into(),
            size: bytes.len() as u64,
            sha1: Some(format!("{:x}", Sha1::digest(bytes))),
            md5: Some(format!("{:x}", Md5::digest(bytes))),
            download_url: None,
            browser_download_url: None,
        };
        let mut manual = tempfile::tempfile()?;
        manual.write_all(bytes)?;
        verify_file(&metadata, &mut manual, None)?;
        assert_eq!(manual.stream_position()?, 0);
        metadata.md5 = Some("0".repeat(32));
        assert!(
            verify_file(&metadata, &mut manual, None)
                .unwrap_err()
                .to_string()
                .contains("MD5")
        );
        metadata.md5 = None;
        metadata.sha1 = Some("0".repeat(40));
        assert!(
            verify_file(&metadata, &mut manual, None)
                .unwrap_err()
                .to_string()
                .contains("SHA-1")
        );
        metadata.sha1 = None;
        verify_file(&metadata, &mut manual, None)?;
        metadata.size -= 1;
        assert!(verify_file(&metadata, &mut manual, None).is_err());
        let cancel = AtomicBool::new(true);
        assert!(
            verify_file(&metadata, &mut manual, Some(&cancel))
                .unwrap_err()
                .to_string()
                .contains("cancelled")
        );
        cancel.store(false, Ordering::Relaxed);
        let blocked = download_file(&metadata, &cancel, |_, _| {}).unwrap_err();
        assert_eq!(
            blocked.downcast_ref::<FlameApiError>(),
            Some(&FlameApiError::BlockedDownload {
                project_id: 1,
                file_id: 2
            })
        );
        metadata.download_url = Some("https://edge.forgecdn.net.example.invalid/file.zip".into());
        assert!(
            download_file(&metadata, &cancel, |_, _| {})
                .unwrap_err()
                .to_string()
                .contains("outside the download origin")
        );
        assert!(is_https_origin(
            &Url::parse("https://edge.forgecdn.net/files/archive.zip")?,
            FORGECDN_ORIGINS
        ));
        assert!(!is_https_origin(
            &Url::parse("https://user:pass@edge.forgecdn.net/files/archive.zip")?,
            FORGECDN_ORIGINS
        ));
        Ok(())
    }

    #[test]
    fn artwork_decode_bounds_size_and_origin() -> Result<()> {
        let expected = image::RgbaImage::from_pixel(2, 1, image::Rgba([20, 40, 60, 127]));
        let mut bytes = Cursor::new(Vec::new());
        image::DynamicImage::from(expected.clone())
            .write_to(&mut bytes, image::ImageFormat::Png)?;
        assert_eq!(decode_icon(bytes.get_ref().as_slice())?, expected);
        assert!(decode_icon(io::repeat(0)).is_err());
        assert!(pack_icon("https://media.forgecdn.net.example.invalid/icon.png").is_err());
        Ok(())
    }

    #[test]
    fn pinned_file_of_delisted_project_needs_explicit_availability_and_distribution() -> Result<()> {
        let mut project: FlameSearchItem = serde_json::from_value(project(10, 6, true))?;
        project.is_available = Some(false);
        let mut file: FlameFileMetadata = serde_json::from_value(file(
            12, 10, Some("https://edge.forgecdn.net/files/test/fixture.jar")
        ))?;
        file.is_available = Some(true);
        assert!(file.resolve(&project)?.download_url.is_none());
        assert!(file.resolve_for(&project, true)?.download_url.is_some());
        for blocked in [None, Some(false)] {
            project.allow_mod_distribution = blocked;
            assert!(file.resolve_for(&project, true)?.download_url.is_none());
            project.allow_mod_distribution = Some(true);
            file.is_available = blocked;
            assert!(file.resolve_for(&project, true)?.download_url.is_none());
            file.is_available = Some(true);
        }
        file.download_url = None;
        assert!(file.resolve_for(&project, true)?.download_url.is_none());
        Ok(())
    }

    #[test]
    #[ignore = "requires a permitted CurseForge API key and contacts the production API"]
    fn live_curseforge_pack_discovery() -> Result<()> {
        let client = CurseForgeClient::from_config()?;
        let filters = FlameFilters::default();
        let results = client.search_packs("", FlameSort::Featured, &filters, 0)?;
        let pack = results
            .packs
            .first()
            .context("CurseForge returned no modpacks")?;
        let details = client.pack_details(pack.id)?;
        assert_eq!(details.id, pack.id);
        assert!(!client.pack_categories()?.is_empty());
        let versions = client.pack_versions(details.id, &filters)?;
        assert!(
            versions
                .iter()
                .all(|version| version.archive.project_id == details.id)
        );
        if let Some(url) = details.logo.as_ref().and_then(FlameLogo::download_url) {
            let icon = pack_icon(url)?;
            assert!(icon.width() > 0 && icon.height() > 0);
        }
        Ok(())
    }

    #[test]
    #[ignore = "uses the configured CurseForge API and downloads a public mod into a temporary fixture"]
    fn live_curseforge_download_resolves_dependencies_fingerprint_and_changelog() -> Result<()> {
        const SODIUM_EXTRA: u32 = 447673;
        const SODIUM_EXTRA_FILE: u32 = 10140842;
        let client = CurseForgeClient::from_config()?;
        let filters = FlameFilters {
            loaders: vec!["fabric".into()],
            minecraft_version: Some("1.21.1".into()),
            release_types: vec!["Release".into()],
            ..Default::default()
        };
        let versions = client.project_versions(Some(6), SODIUM_EXTRA, &filters)?;
        let version = versions.iter().find(|version| version.id == SODIUM_EXTRA_FILE)
            .context("Missing the public Fabric 1.21.1 Sodium Extra fixture")?;
        assert!(version.loaders.iter().any(|loader| loader.eq_ignore_ascii_case("fabric")));
        let required: Vec<_> = version.dependencies.iter().filter(|dependency| dependency.kind() == "required")
            .map(|dependency| dependency.mod_id).collect();
        let projects = client.projects(&required)?;
        assert!(projects.values().any(|project| project.slug == "sodium"));
        assert!(!client.pack_changelog(SODIUM_EXTRA, version.id)?.trim().is_empty());

        let cancelled = AtomicBool::new(false);
        let mut downloaded = download_file(&version.archive, &cancelled, |_, _| {})?;
        let fingerprint = file_fingerprint(&mut downloaded, &cancelled)?;
        assert_eq!(fingerprint, 3_691_677_422);
        let matches = client.match_fingerprints(&[fingerprint])?;
        let file = matches.get(&fingerprint).with_context(|| {
            format!("CurseForge did not identify file {} by fingerprint {fingerprint}", version.id)
        })?;
        assert_eq!((file.project_id, file.file_id), (SODIUM_EXTRA, version.id));
        Ok(())
    }

    #[test]
    fn text_sorts_ascend_and_the_rest_descend() {
        assert_eq!(FlameSort::Name.order(), "asc");
        assert_eq!(FlameSort::Author.order(), "asc");
        assert!(
            [
                FlameSort::Featured,
                FlameSort::Popularity,
                FlameSort::LastUpdated,
                FlameSort::Downloads
            ]
            .iter()
            .all(|sort| sort.order() == "desc")
        );
    }

    #[test]
    fn display_name_has_no_dangling_separator() {
        let mut version = FlameVersion {
            id: 1,
            name: "Pack 1.21.1".into(),
            date_published: String::new(),
            game_versions: vec!["1.21.1".into()],
            loaders: vec![],
            release_type: 9,
            dependencies: Vec::new(),
            archive: FlameResolvedFile {
                project_id: 1,
                project_class_id: Some(MODPACK_CLASS_ID),
                file_id: 1,
                file_name: "a.zip".into(),
                target_folder: "mods".into(),
                size: 1,
                sha1: None,
                md5: None,
                download_url: None,
                browser_download_url: None,
            },
        };
        assert_eq!(version.display_name(), "Pack 1.21.1");
        version.release_type = 2;
        assert_eq!(version.display_name(), "Pack 1.21.1 [Beta]");
    }

    #[test]
    fn direct_id_lookup_ignores_non_modpack_projects() -> Result<()> {
        let (client, requests) = mock_api(vec![
            ("200 OK", "", json!({"data":project(7, MOD_CLASS_ID, true)})),
            ("200 OK", "", json!({"data":[]})),
        ]);
        let page = client.search_packs("#7", FlameSort::Featured, &FlameFilters::default(), 0)?;
        assert!(!page.direct_match);
        assert!(page.packs.is_empty());
        let requests = requests.join().unwrap();
        assert_eq!(requests[0].url.path(), "/v1/mods/7");
        assert_eq!(requests[1].url.path(), "/v1/mods/search");
        Ok(())
    }

    #[test]
    fn bounded_reads_reject_oversized_input() -> Result<()> {
        assert_eq!(read_limited(&b"abcd"[..], 4)?, Some(b"abcd".to_vec()));
        assert_eq!(read_limited(&b"abcde"[..], 4)?, None);
        assert_eq!(read_limited(io::repeat(7), 1024)?, None);
        Ok(())
    }

    #[test]
    fn cdn_clients_are_built_once_and_reused() -> Result<()> {
        assert!(Arc::ptr_eq(
            &cdn_client(Cdn::Files)?,
            &cdn_client(Cdn::Files)?
        ));
        assert!(!Arc::ptr_eq(
            &cdn_client(Cdn::Files)?,
            &cdn_client(Cdn::Artwork)?
        ));
        Ok(())
    }

    #[test]
    fn from_config_requires_a_key_and_respects_runtime_override() -> Result<()> {
        let _guard = crate::build_config::tests::EnvVarGuard::remove("PRISM_CURSEFORGE_API_KEY");
        match crate::build_config::curseforge_api_key() {
            Some(key) => {
                let default_client = CurseForgeClient::from_config()?;
                assert_eq!(default_client.api_key.to_str()?, key);
                if option_env!("PRISM_CURSEFORGE_BUILD_API_KEY").is_none() {
                    assert_eq!(
                        default_client.api_key.to_str()?,
                        crate::build_config::DEFAULT_CURSEFORGE_API_KEY
                    );
                }
            }
            None => {
                let error = CurseForgeClient::from_config().err().unwrap();
                assert_eq!(
                    error.downcast_ref::<FlameApiError>(),
                    Some(&FlameApiError::MissingCredential)
                );
            }
        }

        unsafe { std::env::set_var("PRISM_CURSEFORGE_API_KEY", "  custom-runtime-key  ") };
        let runtime_client = CurseForgeClient::from_config()?;
        assert_eq!(runtime_client.api_key.to_str()?, "custom-runtime-key");

        let empty = CurseForgeClient::new("   ").err().unwrap();
        assert_eq!(
            empty.downcast_ref::<FlameApiError>(),
            Some(&FlameApiError::MissingCredential)
        );
        Ok(())
    }

    #[test]
    fn search_and_file_deserialization_tolerates_explicit_nulls() {
        let item: FlameSearchItem = serde_json::from_str(
            r#"{"id":1,"name":"Pack","slug":null,"summary":null,"downloadCount":null,"authors":null,"links":null,"logo":null}"#,
        )
        .unwrap();
        assert_eq!(item.name, "Pack");
        assert!(item.authors.is_empty());

        let file: FlameFileMetadata = serde_json::from_str(
            r#"{"id":10,"modId":1,"fileName":"pack.zip","fileLength":128,"hashes":null,"gameVersions":null,"releaseType":null,"displayName":null,"fileDate":null}"#,
        )
        .unwrap();
        assert_eq!(file.release_type, 0);
        assert!(file.hashes.is_empty());
        assert!(file.game_versions.is_empty());
    }
}
