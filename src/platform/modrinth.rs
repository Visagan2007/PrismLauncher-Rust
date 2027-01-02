use anyhow::{Context, Result, ensure};
use reqwest::blocking::{Client, ClientBuilder, RequestBuilder, Response};
use reqwest::{StatusCode, Url, header, redirect};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::json;
use sha1::{Digest, Sha1};
use std::collections::HashMap;
use std::fs::File;
use std::io::{self, Read, Seek, Write};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

#[cfg(test)]
use sha2::Sha512;

use crate::system::http::{self, DigestKind, ExpectedHash, TransferError};
use crate::system::progress::{TaskProgress, TaskStepHandle, truncate_url_human_friendly};

pub(crate) fn api_base() -> String {
    crate::build_config::endpoints::modrinth_api()
}
const PACK_SEARCH_LIMIT: usize = 25;
// The reference model advances by 20 even though its API requests 25 hits.
const PACK_SEARCH_STEP: usize = 20;
#[cfg(test)]
const PACK_ICON_MAX_DIMENSION: u32 = 4096;
const PACK_ICON_MAX_BYTES: u64 = 16 * 1024 * 1024;
// Upper bound for any JSON body read into memory (search pages, version lists).
const MAX_JSON_BYTES: u64 = 64 * 1024 * 1024;
// Slowest transfer rate a download must sustain before its timeout expires.

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PackSort {
    #[default]
    Relevance,
    Downloads,
    Follows,
    Newest,
    Updated,
}

impl PackSort {
    pub const ALL: [Self; 5] = [
        Self::Relevance,
        Self::Downloads,
        Self::Follows,
        Self::Newest,
        Self::Updated,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Relevance => "Sort by Relevance",
            Self::Downloads => "Sort by Total Downloads",
            Self::Follows => "Sort by Follows",
            Self::Newest => "Sort by Newest",
            Self::Updated => "Sort by Last Updated",
        }
    }

    fn parameter(self) -> &'static str {
        match self {
            Self::Relevance => "relevance",
            Self::Downloads => "downloads",
            Self::Follows => "follows",
            Self::Newest => "newest",
            Self::Updated => "updated",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModSideFilter {
    ClientSide,
    ServerSide,
    UniversalSide,
}

impl ModSideFilter {
    fn search_facet(self) -> Vec<String> {
        match self {
            Self::ClientSide => [
                "environment:client_only",
                "environment:client_only_server_optional",
                "environment:singleplayer_only",
                "environment:client_or_server",
                "environment:client_or_server_prefers_both",
            ]
            .into_iter()
            .map(str::to_owned)
            .collect(),
            Self::ServerSide => [
                "environment:server_only",
                "environment:server_only_client_optional",
                "environment:dedicated_server_only",
                "environment:client_or_server",
                "environment:client_or_server_prefers_both",
            ]
            .into_iter()
            .map(str::to_owned)
            .collect(),
            Self::UniversalSide => [
                "environment:client_and_server",
                "environment:client_or_server_prefers_both",
            ]
            .into_iter()
            .map(str::to_owned)
            .collect(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PackFilters {
    pub loaders: Vec<String>,
    pub minecraft_versions: Vec<String>,
    pub categories: Vec<String>,
    pub release_types: Vec<String>,
    pub open_source: bool,
    pub exclude_disclosures: Vec<String>,
    pub side: Option<ModSideFilter>,
}

impl PackFilters {
    fn search_facets_for(&self, project_type: &str) -> String {
        let mut facets = Vec::new();
        if !self.loaders.is_empty() {
            facets.push(
                self.loaders
                    .iter()
                    .map(|loader| format!("categories:{loader}"))
                    .collect(),
            );
        }
        if !self.minecraft_versions.is_empty() {
            facets.push(
                self.minecraft_versions
                    .iter()
                    .map(|version| format!("versions:{}", modrinth_game_version(version)))
                    .collect(),
            );
        }
        if let Some(side) = self.side {
            let side_facets = side.search_facet();
            if !side_facets.is_empty() {
                facets.push(side_facets);
            }
        }
        for category in &self.categories {
            facets.push(vec![format!("categories:{category}")]);
        }
        for disclosure in &self.exclude_disclosures {
            facets.push(vec![format!("disclosure_types!={disclosure}")]);
        }
        if self.open_source {
            facets.push(vec!["open_source:true".to_owned()]);
        }
        facets.push(vec![format!("project_type:{project_type}")]);
        json!(facets).to_string()
    }

    fn matches_version(&self, version: &PackVersion, wanted_game_versions: &[String]) -> bool {
        // ModrinthPackIndex.cpp ignores loader names it does not recognize.
        let mut known_loaders = version
            .loaders
            .iter()
            .filter(|loader| {
                matches!(
                    loader.as_str(),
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
            .peekable();
        let matches_loader = self.loaders.is_empty()
            || known_loaders.peek().is_none()
            || known_loaders.any(|loader| self.loaders.contains(loader));
        let matches_release = self.release_types.is_empty()
            || self.release_types.iter().any(|release| {
                release
                    .eq_ignore_ascii_case(release_label(&version.version_type).unwrap_or("Unknown"))
            });
        // `wanted_game_versions` is converted to Modrinth's naming once per list, not once per version.
        let matches_minecraft = wanted_game_versions.is_empty()
            || wanted_game_versions
                .iter()
                .any(|wanted| version.game_versions.contains(wanted));
        matches_loader && matches_release && matches_minecraft
    }
}

#[derive(Clone, Debug, Deserialize)]
pub struct PackProject {
    #[serde(alias = "project_id")]
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub description: String,
    pub slug: Option<String>,
    pub icon_url: Option<String>,
    pub author: Option<String>,
    pub body: Option<String>,
    pub status: Option<String>,
    pub issues_url: Option<String>,
    pub source_url: Option<String>,
    pub wiki_url: Option<String>,
    pub discord_url: Option<String>,
    #[serde(default)]
    pub client_side: Option<String>,
    #[serde(default)]
    pub server_side: Option<String>,
    #[serde(default, deserialize_with = "deserialize_donations")]
    pub donation_urls: Vec<PackDonation>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct PackDonation {
    pub platform: String,
    pub url: String,
}

fn deserialize_donations<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<PackDonation>, D::Error> {
    Ok(Option::deserialize(deserializer)?.unwrap_or_default())
}

pub struct PackSearchPage {
    pub packs: Vec<PackProject>,
    pub total: usize,
    pub next_offset: Option<usize>,
    pub direct_match: bool,
}

#[derive(Deserialize)]
struct PackSearchResponse {
    hits: Vec<PackProject>,
    total_hits: Option<usize>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct PackDependency {
    pub dependency_type: String,
    #[serde(default)]
    pub version_id: Option<String>,
    #[serde(default)]
    pub project_id: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct PackVersion {
    pub id: String,
    #[serde(default)]
    pub project_id: String,
    pub name: String,
    pub version_number: String,
    pub version_type: String,
    pub date_published: String,
    pub game_versions: Vec<String>,
    pub loaders: Vec<String>,
    #[serde(default)]
    pub changelog: Option<String>,
    #[serde(default)]
    pub dependencies: Vec<PackDependency>,
    #[serde(rename = "files", deserialize_with = "select_pack_archive")]
    pub archive: PackArchive,
}

impl PackVersion {
    pub fn display_name(&self) -> String {
        let names_game_version = self.game_versions.iter().any(|version| {
            self.name.contains(version.as_str())
                || self.name.contains(launcher_game_version(version).as_str())
        });
        let game_version = if names_game_version {
            String::new()
        } else {
            self.game_versions
                .first()
                .map_or_else(String::new, |version| {
                    format!(" for {}", launcher_game_version(version))
                })
        };
        let mut detail = if self.name.contains(&self.version_number) {
            String::new()
        } else {
            self.version_number.clone()
        };
        if let Some(label) = release_label(&self.version_type) {
            if !detail.is_empty() {
                detail.push(' ');
            }
            detail.push('[');
            detail.push_str(label);
            detail.push(']');
        }
        if detail.is_empty() {
            format!("{}{game_version}", self.name)
        } else {
            format!("{}{game_version} — {detail}", self.name)
        }
    }
}

#[derive(Clone, Debug)]
pub struct PackArchive {
    pub url: String,
    pub filename: String,
    pub size: u64,
    pub sha1: Option<String>,
    pub sha512: Option<String>,
}

#[derive(Deserialize)]
struct PackArchiveResponse {
    url: String,
    filename: String,
    size: u64,
    primary: bool,
    hashes: PackHashes,
}

#[derive(Deserialize)]
struct PackHashes {
    sha1: Option<String>,
    sha512: Option<String>,
}

fn select_pack_archive<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<PackArchive, D::Error> {
    let files = Vec::<PackArchiveResponse>::deserialize(deserializer)?;
    let selected = files
        .iter()
        .position(|file| file.primary)
        .unwrap_or(files.len().saturating_sub(1));
    let file = files
        .into_iter()
        .nth(selected)
        .ok_or_else(|| serde::de::Error::custom("Modrinth version has no downloadable files"))?;
    Ok(PackArchive {
        url: file.url,
        filename: file.filename,
        size: file.size,
        sha1: file.hashes.sha1,
        sha512: file.hashes.sha512,
    })
}

pub fn modrinth_game_version(version: &str) -> String {
    version.replace(" Pre-Release ", "-pre").replace(' ', "-")
}

fn launcher_game_version(version: &str) -> String {
    version
        .replace("-pre", " Pre Release ")
        .replace('-', " ")
        .replace(" Pre Release ", " Pre-Release ")
}

fn release_label(version_type: &str) -> Option<&'static str> {
    [("release", "Release"), ("beta", "Beta"), ("alpha", "Alpha")]
        .into_iter()
        .find(|(name, _)| version_type.eq_ignore_ascii_case(name))
        .map(|(_, label)| label)
}

pub fn search_packs(
    query: &str,
    sort: PackSort,
    filters: &PackFilters,
    offset: usize,
) -> Result<PackSearchPage> {
    search_typed_at(&client()?, &api_base(), "modpack", query, sort, filters, offset)
}

pub fn search_resources(
    project_type: &str,
    query: &str,
    sort: PackSort,
    filters: &PackFilters,
    offset: usize,
) -> Result<PackSearchPage> {
    search_typed_at(&client()?, &api_base(), project_type, query, sort, filters, offset)
}

pub(crate) fn check_updates_by_hash_cancellable(
    hashes: &[String],
    algorithm: &str,
    loaders: &[String],
    game_versions: &[String],
    cancelled: Option<&AtomicBool>,
) -> Result<HashMap<String, PackVersion>> {
    if hashes.is_empty() {
        return Ok(HashMap::new());
    }
    ensure!(
        !cancelled.is_some_and(|flag| flag.load(Ordering::Relaxed)),
        "Modrinth update check cancelled"
    );
    let mapped_versions: Vec<String> = game_versions
        .iter()
        .map(|v| modrinth_game_version(v))
        .collect();
    let response = client()?
        .post(format!("{}/version_files/update", api_base()))
        .json(&json!({
            "hashes": hashes,
            "algorithm": algorithm,
            "loaders": loaders,
            "game_versions": mapped_versions,
        }))
        .send()
        .map_err(reqwest::Error::without_url)
        .context("Check Modrinth updates")?;
    let raw: HashMap<String, serde_json::Value> =
        decode_pack_search_with_cancel(response, "Modrinth update check", cancelled)?;
    let mut parsed = HashMap::new();
    for (hash, val) in raw {
        if let Ok(ver) = serde_json::from_value::<PackVersion>(val)
            && !ver.id.is_empty()
            && !ver.archive.url.is_empty()
        {
            parsed.insert(hash, ver);
        }
    }
    Ok(parsed)
}

pub(crate) fn find_downloads_by_hash(
    hashes: &[String],
    cancelled: Option<&AtomicBool>,
) -> Result<HashMap<String, Vec<String>>> {
    matching_downloads(hashes, "sha512", cancelled)
}

pub(crate) fn find_curseforge_alternatives(
    hashes: &[String],
    cancelled: &AtomicBool,
) -> Result<HashMap<String, Vec<String>>> {
    matching_downloads(hashes, "sha1", Some(cancelled))
}

fn matching_downloads(
    hashes: &[String],
    algorithm: &str,
    cancelled: Option<&AtomicBool>,
) -> Result<HashMap<String, Vec<String>>> {
    #[derive(Deserialize)]
    struct VersionFiles {
        #[serde(default)]
        files: Vec<VersionFile>,
    }
    #[derive(Deserialize)]
    struct VersionFile {
        url: String,
        hashes: PackHashes,
    }

    let versions: HashMap<String, VersionFiles> =
        query_versions_by_hash(hashes, algorithm, cancelled)?;
    Ok(hashes.iter().filter_map(|hash| {
        let version = versions.get(hash)?;
        let matching = version.files.iter().filter_map(|file| {
            let digest = if algorithm == "sha1" { &file.hashes.sha1 } else { &file.hashes.sha512 };
            digest.as_deref().is_some_and(|value| value.eq_ignore_ascii_case(hash))
                .then(|| file.url.clone())
        }).collect();
        Some((hash.clone(), matching))
    }).collect())
}

fn query_versions_by_hash<T: DeserializeOwned>(
    hashes: &[String],
    algorithm: &str,
    cancelled: Option<&AtomicBool>,
) -> Result<HashMap<String, T>> {
    ensure!(
        !cancelled.is_some_and(|flag| flag.load(Ordering::Relaxed)),
        "Modrinth hash lookup cancelled"
    );
    let response = client()?
        .post(format!("{}/version_files", api_base()))
        .json(&json!({ "hashes": hashes, "algorithm": algorithm }))
        .send()
        .map_err(reqwest::Error::without_url)
        .context("Find Modrinth files by hash")?;
    decode_pack_search_with_cancel(response, "Modrinth hash lookup", cancelled)
}

pub(crate) fn find_installed_versions_by_hash(
    hashes: &[String],
    cancelled: &AtomicBool,
) -> Result<HashMap<String, PackVersion>> {
    let mut response: HashMap<String, serde_json::Value> = query_versions_by_hash(hashes, "sha512", Some(cancelled))?;
    Ok(hashes.iter().filter_map(|hash| {
        let mut record = response.remove(hash)?;
        let files = record.get_mut("files")?.as_array_mut()?;
        files.retain(|file| file["hashes"]["sha512"].as_str().is_some_and(|value| value.eq_ignore_ascii_case(hash)));
        let version = serde_json::from_value::<PackVersion>(record).ok()?;
        (validate_identifier(&version.id).is_ok() && validate_identifier(&version.project_id).is_ok())
            .then_some((hash.clone(), version))
    }).collect())
}

fn search_typed_at(
    client: &Client,
    api: &str,
    project_type: &str,
    query: &str,
    sort: PackSort,
    filters: &PackFilters,
    offset: usize,
) -> Result<PackSearchPage> {
    if offset == 0
        && let Some(project_id) = query.strip_prefix('#')
        && validate_identifier(project_id).is_ok()
    {
        match request_pack_details(client, api, project_id, None) {
            Ok(project) => return Ok(PackSearchPage {
                packs: vec![project],
                total: 1,
                next_offset: None,
                direct_match: true,
            }),
            Err(error) if error.downcast_ref::<reqwest::Error>().and_then(reqwest::Error::status) == Some(StatusCode::NOT_FOUND) => {},
            Err(error) => return Err(error),
        }
    }

    let request = client
        .get(format!("{api}/search"))
        .query(&[
            ("query", query),
            ("index", sort.parameter()),
            ("offset", &offset.to_string()),
            ("limit", &PACK_SEARCH_LIMIT.to_string()),
            ("facets", &filters.search_facets_for(project_type)),
        ]);
    let result: PackSearchResponse = cached_json(request, "Modrinth search", None, true)?;
    let count = result.hits.len();
    Ok(PackSearchPage {
        packs: result.hits,
        total: result
            .total_hits
            .unwrap_or_else(|| offset.saturating_add(count)),
        next_offset: (count >= PACK_SEARCH_STEP)
            .then(|| offset.checked_add(PACK_SEARCH_STEP))
            .flatten(),
        direct_match: false,
    })
}

pub fn pack_details(project_id: &str) -> Result<PackProject> {
    pack_details_cancellable(project_id, None)
}

pub(crate) fn pack_details_cancellable(
    project_id: &str,
    cancelled: Option<&AtomicBool>,
) -> Result<PackProject> {
    validate_identifier(project_id)?;
    ensure!(
        !cancelled.is_some_and(|flag| flag.load(Ordering::Relaxed)),
        "Modrinth modpack details cancelled"
    );
    request_pack_details(&client()?, &api_base(), project_id, cancelled)
}

fn request_pack_details(client: &Client, api: &str, project_id: &str, cancelled: Option<&AtomicBool>) -> Result<PackProject> {
    cached_json(client.get(format!("{api}/project/{project_id}")), "Load Modrinth modpack details", cancelled, true)
}

pub fn pack_versions(project_id: &str, filters: &PackFilters) -> Result<Vec<PackVersion>> {
    pack_versions_cancellable(project_id, filters, None)
}

pub(crate) fn pack_versions_cancellable(
    project_id: &str,
    filters: &PackFilters,
    cancelled: Option<&AtomicBool>,
) -> Result<Vec<PackVersion>> {
    validate_identifier(project_id)?;
    ensure!(
        !cancelled.is_some_and(|flag| flag.load(Ordering::Relaxed)),
        "Modrinth modpack versions cancelled"
    );
    pack_versions_at_with_cancel(&client()?, &api_base(), project_id, filters, cancelled)
}

pub(crate) fn pack_version_cancellable(version_id: &str, cancelled: &AtomicBool) -> Result<PackVersion> {
    validate_identifier(version_id)?;
    ensure!(!cancelled.load(Ordering::Relaxed), "Modrinth dependency lookup cancelled");
    let request = client()?.get(format!("{}/version/{version_id}", api_base()));
    let version: PackVersion = cached_json(request, "Modrinth dependency version", Some(cancelled), false)?;
    ensure!(version.id == version_id && !version.project_id.is_empty() && !version.archive.url.is_empty(),
        "Modrinth returned invalid metadata for dependency version {version_id}");
    Ok(version)
}

pub(crate) fn managed_pack_versions_url(project_id: &str) -> Result<String> {
    validate_identifier(project_id)?;
    Ok(format!("{}/project/{project_id}/version", api_base()))
}

pub fn managed_pack_versions(project_id: &str) -> Result<Vec<PackVersion>> {
    let results = get_json(
        client()?.get(managed_pack_versions_url(project_id)?),
        "Modrinth managed pack versions",
    )?;
    Ok(parse_pack_versions(results, project_id, &PackFilters::default()))
}

#[cfg(test)]
fn pack_versions_at(
    client: &Client,
    api: &str,
    project_id: &str,
    filters: &PackFilters,
) -> Result<Vec<PackVersion>> {
    pack_versions_at_with_cancel(client, api, project_id, filters, None)
}

fn pack_versions_at_with_cancel(
    client: &Client,
    api: &str,
    project_id: &str,
    filters: &PackFilters,
    cancelled: Option<&AtomicBool>,
) -> Result<Vec<PackVersion>> {
    let request = client
        .get(format!("{api}/project/{project_id}/version"))
        .query(&[("include_changelog", "false")]);
    let results: Vec<serde_json::Value> =
        cached_json(request, "Modrinth modpack versions", cancelled, true)?;
    Ok(parse_pack_versions(results, project_id, filters))
}

fn parse_pack_versions(
    results: Vec<serde_json::Value>,
    project_id: &str,
    filters: &PackFilters,
) -> Vec<PackVersion> {
    let wanted_game_versions: Vec<String> = filters
        .minecraft_versions
        .iter()
        .map(|version| modrinth_game_version(version))
        .collect();
    let mut versions: Vec<_> = results
        .into_iter()
        .filter_map(|value| serde_json::from_value::<PackVersion>(value).ok())
        .filter(|version| {
            version.project_id == project_id
                && !version.id.is_empty()
                && !version.archive.url.is_empty()
                && !version.game_versions.is_empty()
                && filters.matches_version(version, &wanted_game_versions)
        })
        .collect();
    versions.sort_by(|left, right| right.date_published.cmp(&left.date_published));
    versions
}

pub fn pack_categories() -> Result<Vec<String>> {
    resource_categories("modpack")
}

pub fn resource_categories(project_type: &str) -> Result<Vec<String>> {
    #[derive(Deserialize)]
    struct Category {
        name: String,
        project_type: String,
    }

    let categories: Vec<Category> = get_json(
        client()?.get(format!("{}/tag/category", api_base())),
        "Modrinth resource categories",
    )?;
    Ok(categories
        .into_iter()
        .filter(|category| category.project_type == project_type)
        .map(|category| category.name)
        .collect())
}

pub fn pack_icon(url: &str) -> Result<image::RgbaImage> {
    let url = Url::parse(url).context("Modrinth returned an invalid pack icon URL")?;
    ensure!(
        is_pack_cdn(&url),
        "Modrinth pack icon URL is outside the download origin"
    );
    let request = pack_cdn_client()?
        .get(url)
        .timeout(Duration::from_secs(15));
    use crate::system::http_cache::{self, Family, ARTWORK_MODE};
    http_cache::request(Family::Modrinth, request, PACK_ICON_MAX_BYTES, ARTWORK_MODE, None,
        http_cache::success, |bytes| decode_pack_icon(bytes),
    ).context("Download Modrinth pack icon")
}

fn decode_pack_icon(source: impl Read) -> Result<image::RgbaImage> {
    let mut bytes = Vec::new();
    source
        .take(PACK_ICON_MAX_BYTES + 1)
        .read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 <= PACK_ICON_MAX_BYTES,
        "Modrinth pack icon exceeds the download size limit"
    );
    super::decode_icon(
        &bytes,
        &[
            image::ImageFormat::Png,
            image::ImageFormat::Jpeg,
            image::ImageFormat::WebP,
            image::ImageFormat::Gif,
            image::ImageFormat::Ico,
        ],
        "Modrinth pack icon",
    )
}

struct ModrinthVerifyWriter<W, F> {
    inner: W,
    secondary_sha1: Option<Sha1>,
    written: u64,
    expected_size: u64,
    on_progress: F,
}

impl<W: Write, F: FnMut(u64, u64)> Write for ModrinthVerifyWriter<W, F> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let count = self.inner.write(buf)?;
        if let Some(sha1) = self.secondary_sha1.as_mut() {
            sha1.update(&buf[..count]);
        }
        self.written = self.written.saturating_add(count as u64);
        (self.on_progress)(self.written, self.expected_size);
        Ok(count)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

enum StagedModrinthDownload {
    File(File),
    Path(tempfile::TempPath),
}

enum ModrinthTargetWriter {
    File(File),
    Named(tempfile::NamedTempFile),
}

impl Write for ModrinthTargetWriter {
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

#[cfg(test)]
pub fn download_pack_archive(
    archive: &PackArchive,
    cancelled: &AtomicBool,
    progress: impl FnMut(u64, u64),
) -> Result<File> {
    download_pack_archive_with_progress(archive, cancelled, None, progress)
}

pub(crate) fn download_pack_archive_with_progress(
    archive: &PackArchive,
    cancelled: &AtomicBool,
    task_progress: Option<&Arc<TaskProgress>>,
    progress: impl FnMut(u64, u64),
) -> Result<File> {
    ensure!(
        !cancelled.load(Ordering::Relaxed) && !task_progress.is_some_and(|p| p.is_cancelled()),
        "Modrinth modpack download cancelled"
    );
    let url =
        Url::parse(&archive.url).context("Modrinth returned an invalid modpack archive URL")?;
    ensure!(
        is_pack_cdn(&url),
        "Modrinth modpack archive URL is outside the download origin"
    );
    let step = task_progress.map(|p| {
        p.set_status_if_empty("Downloading modpack...");
        p.begin_step(format!(
            "Requesting {}",
            truncate_url_human_friendly(&url, 80, false)
        ))
    });
    let result = match download_pack_archive_inner(
        archive,
        None,
        cancelled,
        task_progress,
        step.as_ref(),
        progress,
    ) {
        Ok(StagedModrinthDownload::File(file)) => Ok(file),
        Ok(StagedModrinthDownload::Path(_)) => unreachable!(),
        Err(err) => Err(anyhow::Error::from(err)),
    };
    match (step, &result) {
        (Some(step), Ok(_)) => step.finish_ok(),
        (Some(step), Err(_)) => step.finish_err(),
        (None, _) => {}
    }
    result
}

pub(crate) fn download_pack_archive_for_job(
    archive: &PackArchive,
    stage_dir: &Path,
    cancelled: &AtomicBool,
    step: Option<&TaskStepHandle>,
) -> std::result::Result<tempfile::TempPath, TransferError> {
    match download_pack_archive_inner(archive, Some(stage_dir), cancelled, None, step, |_, _| {})? {
        StagedModrinthDownload::Path(path) => Ok(path),
        StagedModrinthDownload::File(_) => unreachable!(),
    }
}

fn validate_pack_archive_metadata(url: &Url, archive: &PackArchive) -> std::result::Result<(), TransferError> {
    if archive.size == 0 {
        return Err(TransferError::new(
            Some(url),
            "Modrinth did not supply a valid modpack archive size",
        ));
    }
    let sha1 = archive.sha1.as_deref();
    let sha512 = archive.sha512.as_deref();
    if !((sha1.is_some() || sha512.is_some())
        && sha1.is_none_or(|hash| hex_digest(hash, 40))
        && sha512.is_none_or(|hash| hex_digest(hash, 128)))
    {
        return Err(TransferError::new(
            Some(url),
            "Modrinth did not supply valid modpack archive hashes",
        ));
    }
    Ok(())
}

fn download_pack_archive_inner(
    archive: &PackArchive,
    stage_dir: Option<&Path>,
    cancelled: &AtomicBool,
    task_progress: Option<&Arc<TaskProgress>>,
    step: Option<&TaskStepHandle>,
    mut progress: impl FnMut(u64, u64),
) -> std::result::Result<StagedModrinthDownload, TransferError> {
    let is_cancelled = || {
        cancelled.load(Ordering::Relaxed)
            || task_progress.is_some_and(|p| p.is_cancelled())
            || step.is_some_and(|s| s.is_cancelled())
    };
    if is_cancelled() {
        return Err(TransferError::cancelled(None));
    }
    let url = Url::parse(&archive.url)
        .context("Modrinth returned an invalid modpack archive URL")
        .map_err(|err| TransferError::from_anyhow(None, err))?;
    if !is_pack_cdn(&url) {
        return Err(TransferError::new(
            Some(&url),
            "Modrinth modpack archive URL is outside the download origin",
        ));
    }
    validate_pack_archive_metadata(&url, archive)?;
    if stage_dir.is_some()
        && let Some(step_handle) = step
    {
        step_handle.set_status(format!(
            "Requesting {}",
            truncate_url_human_friendly(&url, 80, true)
        ));
    }
    let client = pack_cdn_client_for_url(&url)
        .map_err(|err| TransferError::from_anyhow(Some(&url), err))?;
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
        .is_some_and(|size| size != archive.size)
    {
        return Err(TransferError::new(
            Some(&url),
            "Modrinth archive download reported a different size",
        ));
    }
    let mut downloaded = match stage_dir {
        Some(dir) => ModrinthTargetWriter::Named(
            tempfile::NamedTempFile::new_in(dir)
                .context("Create staged Modrinth archive")
                .map_err(|err| TransferError::from_anyhow(Some(&url), err))?,
        ),
        None => ModrinthTargetWriter::File(
            tempfile::tempfile()
                .context("Create temporary Modrinth modpack archive")
                .map_err(|err| TransferError::from_anyhow(Some(&url), err))?,
        ),
    };
    progress(0, archive.size);
    let sha1 = archive.sha1.as_deref();
    let sha512 = archive.sha512.as_deref();
    let (primary_hash, secondary_sha1) = match (sha512, sha1) {
        (Some(s512), secondary) => (
            Some(ExpectedHash {
                kind: DigestKind::Sha512,
                hex: s512,
            }),
            secondary.map(|expected| (Sha1::new(), expected)),
        ),
        (None, Some(s1)) => (
            Some(ExpectedHash {
                kind: DigestKind::Sha1,
                hex: s1,
            }),
            None,
        ),
        (None, None) => (None, None),
    };
    let (secondary_hasher, secondary_expected) = match secondary_sha1 {
        Some((h, e)) => (Some(h), Some(e)),
        None => (None, None),
    };
    let mut writer = ModrinthVerifyWriter {
        inner: http::buffered_download_writer(&mut downloaded, Some(archive.size)),
        secondary_sha1: secondary_hasher,
        written: 0,
        expected_size: archive.size,
        on_progress: progress,
    };
    http::stream_to_writer(
        response,
        &mut writer,
        archive.size,
        Some(archive.size),
        primary_hash,
        Some(cancelled),
        step,
    )
    .map_err(|err| TransferError::from_anyhow(Some(&url), err))?;
    if is_cancelled() {
        return Err(TransferError::cancelled(Some(&url)));
    }
    if let (Some(sha1_hasher), Some(expected)) = (writer.secondary_sha1.take(), secondary_expected)
        && !format!("{:x}", sha1_hasher.finalize()).eq_ignore_ascii_case(expected)
    {
        return Err(TransferError::new(
            Some(&url),
            "Modpack archive file size or hash does not match Modrinth metadata",
        ));
    }
    writer
        .flush()
        .map_err(|err| TransferError::from_anyhow(Some(&url), err.into()))?;
    drop(writer);
    match downloaded {
        ModrinthTargetWriter::File(mut file) => {
            file.rewind()
                .context("Rewind the Modrinth modpack archive")
                .map_err(|err| TransferError::from_anyhow(Some(&url), err))?;
            Ok(StagedModrinthDownload::File(file))
        }
        ModrinthTargetWriter::Named(named) => Ok(StagedModrinthDownload::Path(named.into_temp_path())),
    }
}

#[cfg(test)]
fn is_test_loopback(url: &Url) -> bool {
    url.scheme() == "http"
        && url.username().is_empty()
        && url.password().is_none()
        && matches!(url.host_str(), Some("127.0.0.1" | "localhost" | "[::1]"))
}

pub(crate) fn is_pack_cdn(url: &Url) -> bool {
    #[cfg(test)]
    if is_test_loopback(url) {
        return true;
    }
    url.scheme() == "https"
        && url.host_str() == Some("cdn.modrinth.com")
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
}

fn pack_cdn_redirect_policy() -> redirect::Policy {
    redirect::Policy::custom(|attempt| {
        if attempt.previous().len() >= 5 || !is_pack_cdn(attempt.url()) {
            attempt.error(
                "Modrinth redirect left the download origin or exceeded the redirect limit",
            )
        } else {
            attempt.follow()
        }
    })
}

fn pack_cdn_client() -> Result<Client> {
    let client = CDN_CLIENT.get_or_init(|| {
        let builder = http::download_client_builder()?;
        #[cfg(not(test))]
        let builder = builder.https_only(true);
        builder
            .redirect(pack_cdn_redirect_policy())
            .build()
            .context("Set up the Modrinth CDN client")
    })?;
    Ok((*client).clone())
}

pub(crate) fn pack_cdn_client_for_url(_url: &Url) -> Result<Client> {
    #[cfg(test)]
    if is_test_loopback(_url) {
        return http::direct_test_client_builder(http::configured_timeout())
        .redirect(pack_cdn_redirect_policy())
        .build()
        .context("Set up the Modrinth test CDN client");
    }
    pack_cdn_client()
}

fn validate_identifier(id: &str) -> Result<()> {
    ensure!(
        !id.is_empty()
            && id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_')),
        "Invalid Modrinth identifier"
    );
    Ok(())
}

fn hex_digest(value: &str, length: usize) -> bool {
    value.len() == length && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

#[cfg(test)]
fn verify_download(
    mut source: impl Read,
    mut output: impl Write,
    expected_size: u64,
    expected_sha1: Option<&str>,
    expected_sha512: Option<&str>,
    label: &str,
    mut progress: impl FnMut(u64) -> Result<()>,
) -> Result<()> {
    let mut size = 0_u64;
    let mut sha1 = Sha1::new();
    let mut sha512 = Sha512::new();
    let mut buffer = [0; 64 * 1024];
    loop {
        progress(size)?;
        let read = match source.read(&mut buffer) {
            Ok(read) => read,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error).with_context(|| format!("Read {label} download")),
        };
        if read == 0 {
            break;
        }
        size = size
            .checked_add(read as u64)
            .with_context(|| format!("{label} download size overflow"))?;
        ensure!(
            size <= expected_size,
            "{label} download exceeds its declared size"
        );
        let chunk = &buffer[..read];
        if expected_sha1.is_some() {
            sha1.update(chunk);
        }
        if expected_sha512.is_some() {
            sha512.update(chunk);
        }
        output
            .write_all(chunk)
            .with_context(|| format!("Write {label} download"))?;
    }
    ensure!(
        size == expected_size
            && expected_sha1
                .is_none_or(|hash| format!("{:x}", sha1.finalize()).eq_ignore_ascii_case(hash))
            && expected_sha512
                .is_none_or(|hash| format!("{:x}", sha512.finalize()).eq_ignore_ascii_case(hash)),
        "{label} file size or hash does not match Modrinth metadata"
    );
    Ok(())
}

static API_CLIENT: crate::system::http::DynamicClientCache =
    crate::system::http::DynamicClientCache::new();
static CDN_CLIENT: crate::system::http::DynamicClientCache =
    crate::system::http::DynamicClientCache::new();

/// The process-wide Modrinth API client.
///
/// A blocking reqwest client owns a worker thread, a connection pool and a TLS
/// configuration. Building one per call spawned a thread and repeated the TLS
/// handshake for every request (once per pack icon, for example), so each client
/// is built once and shared.
fn client() -> Result<Client> {
    #[cfg(test)]
    if let Ok(url) = Url::parse(&api_base())
        && is_test_loopback(&url)
    {
        return crate::system::http::direct_test_client_builder(
            crate::system::http::configured_timeout().max(Duration::from_secs(30)),
        )
        .redirect(redirect::Policy::none())
        .build()
        .context("Set up the Modrinth test client");
    }
    shared_client(&API_CLIENT, "Set up the Modrinth client", |builder| {
        builder.redirect(redirect::Policy::none())
    })
}

fn shared_client(
    cache: &'static crate::system::http::DynamicClientCache,
    context: &'static str,
    configure: impl FnOnce(ClientBuilder) -> ClientBuilder,
) -> Result<Client> {
    let client = cache.get_or_init(|| configure(client_builder()?).build().context(context))?;
    Ok((*client).clone())
}

fn client_builder() -> Result<ClientBuilder> {
    let builder = crate::system::http::client_builder(
        crate::system::http::configured_timeout().max(Duration::from_secs(30)),
    )?;
    #[cfg(not(test))]
    let builder = builder.https_only(true);
    Ok(builder)
}

fn get_json<T: DeserializeOwned>(request: RequestBuilder, action: &str) -> Result<T> {
    cached_json(request, action, None, false)
}

fn cached_json<T: DeserializeOwned>(request: RequestBuilder, action: &str, cancelled: Option<&AtomicBool>, check_api_version: bool) -> Result<T> {
    use crate::system::http_cache::{self, Family, CATALOG_MODE};
    http_cache::request(Family::Modrinth, request, MAX_JSON_BYTES, CATALOG_MODE, cancelled,
        |response| {
            ensure!(!check_api_version || response.status() != StatusCode::CONFLICT,
                "Modrinth API version too old!\nPlease update Prism Launcher (Rust)!");
            http_cache::success(response).with_context(|| format!("{action} failed ({})", response.status()))
        },
        |body| serde_json::from_slice(body).with_context(|| format!("Read response for {action}")),
    )
}

fn decode_pack_search_with_cancel<T: DeserializeOwned>(response: Response, action: &str, cancelled: Option<&AtomicBool>) -> Result<T> {
    ensure!(response.status() != StatusCode::CONFLICT,
        "Modrinth API version too old!\nPlease update Prism Launcher (Rust)!");
    decode_json_with_cancel(response, action, cancelled)
}

fn decode_json_with_cancel<T: DeserializeOwned>(
    response: Response,
    action: &str,
    cancelled: Option<&AtomicBool>,
) -> Result<T> {
    let status = response.status();
    ensure!(status.is_success(), "{action} failed ({status})");
    let body = crate::system::http::read_limited_bytes(response, MAX_JSON_BYTES, cancelled)
        .with_context(|| format!("Read response for {action}"))?;
    serde_json::from_slice(&body).with_context(|| format!("Read response for {action}"))
}

#[cfg(test)]
mod tests {
    use anyhow::bail;
    use super::*;
    use std::io::{BufRead, BufReader, Cursor};
    use std::net::TcpListener;
    use std::thread::{self, JoinHandle};

    fn mock_pack_api(
        responses: Vec<(&'static str, serde_json::Value)>,
    ) -> (Client, String, JoinHandle<Vec<Url>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let api = format!("http://{}/v2", listener.local_addr().unwrap());
        let requests = thread::spawn(move || {
            responses.into_iter().map(|(status, body)| {
                let (mut stream, _) = listener.accept().unwrap();
                stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
                let mut headers = BufReader::new(&stream).lines();
                let request = headers.next().unwrap().unwrap();
                assert!(request.starts_with("GET "));
                let path = request.split_whitespace().nth(1).unwrap();
                for line in headers {
                    if line.unwrap().is_empty() {
                        break;
                    }
                }
                let body = body.to_string();
                write!(stream, "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}", body.len()).unwrap();
                Url::parse(&format!("http://localhost{path}")).unwrap()
            }).collect()
        });
        let client = crate::system::http::direct_test_client(Duration::from_secs(5));
        (client, api, requests)
    }

    fn project_hit(index: usize) -> serde_json::Value {
        json!({"project_id": format!("id{index}"), "title": format!("Pack {index}"), "description": "Summary", "icon_url": null})
    }

    #[test]
    fn packs_search_applies_facets_and_reference_page_step() -> Result<()> {
        let first: Vec<_> = (0..25).map(project_hit).collect();
        let second: Vec<_> = (20..39).map(project_hit).collect();
        let (client, api, requests) = mock_pack_api(vec![
            ("200 OK", json!({"hits": first, "total_hits": 39})),
            ("200 OK", json!({"hits": second, "total_hits": 39})),
        ]);
        let filters = PackFilters {
            loaders: vec!["forge".to_owned(), "fabric".to_owned()],
            minecraft_versions: vec!["1.21.1".to_owned(), "1.21 Pre-Release 1".to_owned()],
            categories: vec!["adventure".to_owned(), "technology".to_owned()],
            release_types: vec!["beta".to_owned()],
            open_source: true,
            exclude_disclosures: vec!["telemetry".to_owned()],
            ..Default::default()
        };
        let search = "tech & adventure + 日本語";
        let first =
            search_typed_at(&client, &api, "modpack", search, PackSort::Follows, &filters, 0)?;
        assert_eq!(first.total, 39);
        assert_eq!(first.packs[0].id, "id0");
        assert_eq!(first.next_offset, Some(20));
        let second = search_typed_at(
            &client,
            &api,
            "modpack",
            search,
            PackSort::Follows,
            &filters,
            first.next_offset.unwrap(),
        )?;
        assert_eq!(second.packs[0].id, "id20");
        assert_eq!(second.next_offset, None);
        let urls = requests.join().unwrap();
        for (url, offset) in urls.into_iter().zip(["0", "20"]) {
            assert_eq!(url.path(), "/v2/search");
            let parameters: HashMap<_, _> = url.query_pairs().collect();
            assert_eq!(parameters["query"], search);
            assert_eq!(parameters["index"], "follows");
            assert_eq!(parameters["limit"], "25");
            assert_eq!(parameters["offset"], offset);
            assert_eq!(
                serde_json::from_str::<serde_json::Value>(&parameters["facets"])?,
                json!([
                    ["categories:forge", "categories:fabric"],
                    ["versions:1.21.1", "versions:1.21-pre1"],
                    ["categories:adventure"],
                    ["categories:technology"],
                    ["disclosure_types!=telemetry"],
                    ["open_source:true"],
                    ["project_type:modpack"],
                ])
            );
        }
        Ok(())
    }

    #[test]
    fn packs_search_resolves_direct_projects_and_falls_back_only_on_missing_projects() -> Result<()>
    {
        let (client, api, requests) = mock_pack_api(vec![
            (
                "200 OK",
                json!({"id": "project", "title": "Pack", "body": "**Markdown**", "donation_urls": null}),
            ),
            ("404 Not Found", json!({})),
            ("200 OK", json!({"hits": [project_hit(1)]})),
            ("409 Conflict", json!({})),
            ("429 Too Many Requests", json!({})),
        ]);
        let filters = PackFilters::default();
        let lookup = |query| {
            search_typed_at(&client, &api, "modpack", query, PackSort::default(), &filters, 0)
        };
        let direct = lookup("#slug")?;
        assert!(direct.direct_match);
        assert_eq!(direct.next_offset, None);
        assert_eq!(direct.packs[0].id, "project");
        assert_eq!(direct.packs[0].body.as_deref(), Some("**Markdown**"));
        assert!(direct.packs[0].donation_urls.is_empty());
        let fallback = lookup("#missing")?;
        assert!(!fallback.direct_match);
        assert_eq!(fallback.packs[0].id, "id1");
        assert!(
            matches!(lookup("#conflict"), Err(error) if error.to_string().contains("API version too old"))
        );
        assert!(matches!(lookup("query"), Err(error) if error.to_string().contains("429")));
        let urls = requests.join().unwrap();
        assert_eq!(urls[0].path(), "/v2/project/slug");
        assert_eq!(urls[1].path(), "/v2/project/missing");
        assert_eq!(urls[2].path(), "/v2/search");
        let query: HashMap<_, _> = urls[2].query_pairs().collect();
        assert_eq!(query["query"], "#missing");
        assert_eq!(query["index"], "relevance");
        Ok(())
    }

    #[test]
    fn pack_versions_selects_primary_or_last_file_and_filters_newest_first() -> Result<()> {
        let archive = |name: &str, primary| {
            json!({
                "filename": name, "primary": primary, "size": 12, "hashes": {"sha512": "1".repeat(128)},
                "url": format!("https://cdn.modrinth.com/{name}"),
            })
        };
        let version = |id: &str, date: &str, channel: &str, files| {
            json!({
                "name": "Pack title", "id": id, "project_id": "pack", "version_number": id,
                "version_type": channel, "date_published": date, "loaders": ["forge"],
                "game_versions": ["1.21-pre1"], "files": files,
            })
        };
        let results = json!([
            version("old", "2026-01-01", "release", vec![archive("first.mrpack", false), archive("last.mrpack", false)]),
            version("new", "2026-03-01", "release", vec![archive("main.mrpack", true), archive("alt.mrpack", false)]),
            version("beta", "2026-05-01", "beta", vec![archive("beta.mrpack", true)]),
            version("broken", "2026-07-01", "release", vec![]),
            {"name": "malformed API entry"},
        ]);
        let (client, api, requests) = mock_pack_api(vec![("200 OK", results)]);
        let filters = PackFilters {
            loaders: vec!["forge".to_owned()],
            minecraft_versions: vec!["1.21 Pre-Release 1".to_owned()],
            release_types: vec!["release".to_owned()],
            ..Default::default()
        };
        let versions = pack_versions_at(&client, &api, "pack", &filters)?;
        assert_eq!(
            versions
                .iter()
                .map(|version| version.id.as_str())
                .collect::<Vec<_>>(),
            ["new", "old"]
        );
        assert_eq!(versions[0].archive.filename, "main.mrpack");
        assert_eq!(versions[1].archive.filename, "last.mrpack");
        assert_eq!(
            versions[0].archive.sha512.as_deref(),
            Some("1".repeat(128).as_str())
        );
        assert_eq!(
            versions[0].display_name(),
            "Pack title for 1.21 Pre-Release 1 — new [Release]"
        );
        let urls = requests.join().unwrap();
        assert_eq!(urls[0].path(), "/v2/project/pack/version");
        assert_eq!(urls[0].query(), Some("include_changelog=false"));
        Ok(())
    }

    #[test]
    fn pack_archive_stream_checks_size_hash_and_cancellation() -> Result<()> {
        let bytes = b"modpack archive";
        let expected_sha512 = format!("{:x}", Sha512::digest(bytes));
        let size = bytes.len() as u64;
        let mut received = Vec::new();
        let mut progress = Vec::new();
        verify_download(
            &bytes[..],
            &mut received,
            size,
            None,
            Some(&expected_sha512),
            "Modpack archive",
            |size| {
                progress.push(size);
                Ok(())
            },
        )?;
        assert_eq!(received, bytes);
        assert_eq!(progress, vec![0, size]);
        assert!(
            verify_download(
                &b"different pack!"[..],
                io::sink(),
                size,
                None,
                Some(&expected_sha512),
                "Modpack archive",
                |_| Ok(())
            )
            .is_err()
        );
        assert!(
            verify_download(
                &bytes[..],
                io::sink(),
                size - 1,
                None,
                Some(&expected_sha512),
                "Modpack archive",
                |_| Ok(())
            )
            .is_err()
        );
        assert!(
            verify_download(
                &bytes[..],
                io::sink(),
                size,
                None,
                Some(&expected_sha512),
                "Modpack archive",
                |_| bail!("cancelled")
            )
            .is_err()
        );
        let archive = PackArchive {
            url: "https://cdn.modrinth.com.example.com/archive.mrpack".to_owned(),
            filename: "archive.mrpack".to_owned(),
            size,
            sha1: None,
            sha512: Some(expected_sha512),
        };
        let cancelled = AtomicBool::new(false);
        let error = download_pack_archive(&archive, &cancelled, |_, _| {}).unwrap_err();
        assert!(error.to_string().contains("outside the download origin"));
        cancelled.store(true, Ordering::Relaxed);
        let error = download_pack_archive(&archive, &cancelled, |_, _| {}).unwrap_err();
        assert!(error.to_string().contains("cancelled"));
        Ok(())
    }

    #[test]
    fn pack_icon_decodes_png_and_webp_with_byte_and_dimension_limits() -> Result<()> {
        let pixel = image::Rgba([20, 40, 60, 127]);
        let expected = image::RgbaImage::from_pixel(2, 1, pixel);
        for format in [image::ImageFormat::Png, image::ImageFormat::WebP] {
            let mut bytes = Cursor::new(Vec::new());
            image::DynamicImage::from(expected.clone()).write_to(&mut bytes, format)?;
            assert_eq!(decode_pack_icon(bytes.get_ref().as_slice())?, expected);
        }
        let mut bytes = Cursor::new(Vec::new());
        image::DynamicImage::new_rgba8(PACK_ICON_MAX_DIMENSION + 1, 1)
            .write_to(&mut bytes, image::ImageFormat::Png)?;
        assert!(decode_pack_icon(bytes.get_ref().as_slice()).is_err());
        assert!(decode_pack_icon(io::repeat(0)).is_err());
        assert!(decode_pack_icon(&b"not an image"[..]).is_err());
        assert!(pack_icon("https://example.com/icon.webp").is_err());
        Ok(())
    }

    #[test]
    #[ignore = "uses Modrinth's public production API and CDN"]
    fn live_modrinth_modpack_metadata_and_artwork() -> Result<()> {
        let filters = PackFilters::default();
        let results = search_packs("", PackSort::Relevance, &filters, 0)?;
        let hit = results
            .packs
            .iter()
            .find(|pack| pack.icon_url.as_deref().is_some_and(|url| !url.is_empty()))
            .context("Modrinth returned no packs with artwork")?;
        let details = pack_details(&hit.id)?;
        assert_eq!(details.id, hit.id);
        let versions = pack_versions(&hit.id, &filters)?;
        assert!(!versions.is_empty());
        assert!(versions[0].archive.size > 0);
        assert!(!pack_categories()?.is_empty());
        let artwork = pack_icon(hit.icon_url.as_deref().unwrap())?;
        assert!(artwork.width() > 0 && artwork.height() > 0);
        Ok(())
    }

    #[test]
    #[ignore = "uses Modrinth's public production API"]
    fn live_modrinth_resource_catalogs_respect_game_version() -> Result<()> {
        use crate::instances::resources::ResourceKind;

        let game_version = "1.21.1";
        for kind in [
            ResourceKind::Mods,
            ResourceKind::ResourcePacks,
            ResourceKind::DataPacks,
            ResourceKind::ShaderPacks,
        ] {
            let project_type = kind.modrinth_project_type();
            let filters = PackFilters {
                minecraft_versions: vec![game_version.to_owned()],
                ..Default::default()
            };
            let categories = resource_categories(project_type)?;
            // Modrinth's category catalog may omit a separate datapack list.
            if kind != ResourceKind::DataPacks {
                assert!(!categories.is_empty(), "{project_type}");
            }
            let result = search_resources(project_type, "", PackSort::Relevance, &filters, 0)?;
            let hit = result.packs.first().with_context(|| {
                format!("No {project_type} results for {game_version}")
            })?;
            assert_eq!(pack_details(&hit.id)?.id, hit.id);
            let versions = pack_versions(&hit.id, &filters)?;
            assert!(!versions.is_empty(), "{project_type} {}", hit.id);
            assert!(versions.iter().all(|version| {
                version.game_versions.iter().any(|game| game == game_version)
                    && version.archive.size > 0
            }));
        }
        Ok(())
    }

    fn pack_version(name: &str, number: &str, kind: &str) -> PackVersion {
        PackVersion {
            id: "id".to_owned(),
            project_id: "project".to_owned(),
            name: name.to_owned(),
            version_number: number.to_owned(),
            version_type: kind.to_owned(),
            date_published: String::new(),
            game_versions: vec!["1.21-pre1".to_owned()],
            loaders: Vec::new(),
            changelog: None,
            dependencies: Vec::new(),
            archive: PackArchive {
                url: String::new(),
                filename: String::new(),
                size: 0,
                sha1: None,
                sha512: None,
            },
        }
    }

    #[test]
    fn display_name_omits_empty_segments() {
        assert_eq!(
            pack_version("Pack", "", "release").display_name(),
            "Pack for 1.21 Pre-Release 1 \u{2014} [Release]"
        );
        assert_eq!(
            pack_version("Pack 1.21 Pre-Release 1 v2", "v2", "weird").display_name(),
            "Pack 1.21 Pre-Release 1 v2"
        );
        assert_eq!(release_label("BETA"), Some("Beta"));
        assert_eq!(release_label("snapshot"), None);
    }

    struct InterruptedOnce<'a> {
        data: &'a [u8],
        interrupted: bool,
    }

    impl Read for InterruptedOnce<'_> {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            if !self.interrupted {
                self.interrupted = true;
                return Err(io::ErrorKind::Interrupted.into());
            }
            self.data.read(buffer)
        }
    }

    #[test]
    fn download_verification_retries_interrupted_reads() -> Result<()> {
        let bytes = b"modpack archive";
        let sha512 = format!("{:x}", Sha512::digest(bytes));
        let mut received = Vec::new();
        verify_download(
            InterruptedOnce {
                data: bytes,
                interrupted: false,
            },
            &mut received,
            bytes.len() as u64,
            None,
            Some(&sha512),
            "Modpack archive",
            |_| Ok(()),
        )?;
        assert_eq!(received, bytes);
        Ok(())
    }

    #[test]
    fn download_pack_archive_for_job_stages_temp_path_and_maps_rate_limit_and_origin_errors() -> Result<()> {
        let payload = b"modrinth-jar-contents";
        let sha512 = format!("{:x}", Sha512::digest(payload));
        let sha1 = format!("{:x}", Sha1::digest(payload));

        let listener = TcpListener::bind("127.0.0.1:0")?;
        let addr = listener.local_addr()?;
        let server = thread::spawn(move || {
            for idx in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut line = String::new();
                while reader.read_line(&mut line).unwrap_or(0) > 0 {
                    if line == "\r\n" || line == "\n" {
                        break;
                    }
                    line.clear();
                }
                if idx == 0 {
                    let _ = stream.write_all(
                        b"HTTP/1.1 429 Too Many Requests\r\nRetry-After: 7\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    );
                } else {
                    let _ = write!(
                        stream,
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        payload.len()
                    );
                    let _ = stream.write_all(payload);
                }
            }
        });

        let stage_dir = tempfile::tempdir()?;
        let cancel = AtomicBool::new(false);
        let progress = TaskProgress::noop();
        let step_err = progress.begin_step("");
        let rate_limited = PackArchive {
            url: format!("http://{addr}/limited.jar"),
            filename: "limited.jar".into(),
            size: payload.len() as u64,
            sha1: Some(sha1.clone()),
            sha512: Some(sha512.clone()),
        };
        let err = download_pack_archive_for_job(&rate_limited, stage_dir.path(), &cancel, Some(&step_err))
            .unwrap_err();
        step_err.finish_err();
        assert_eq!(err.http_status, Some(429));
        assert_eq!(err.retry_after_secs, Some(7));

        let step_ok = progress.begin_step("");
        let valid = PackArchive {
            url: format!("http://{addr}/ok.jar"),
            filename: "ok.jar".into(),
            size: payload.len() as u64,
            sha1: Some(sha1),
            sha512: Some(sha512.clone()),
        };
        let temp_path = download_pack_archive_for_job(&valid, stage_dir.path(), &cancel, Some(&step_ok))?;
        step_ok.finish_ok();
        assert_eq!(temp_path.parent(), Some(stage_dir.path()));
        assert_eq!(std::fs::read(&temp_path)?, payload);
        let snap = progress.snapshot();
        assert!(
            snap.steps[1].status.starts_with("Requesting http://"),
            "step status should record Requesting URL, got {:?}",
            snap.steps[1].status
        );
        drop(temp_path);

        let untrusted = PackArchive {
            url: "https://cdn.modrinth.com.example.com/bad.jar".into(),
            filename: "bad.jar".into(),
            size: payload.len() as u64,
            sha1: None,
            sha512: Some(sha512),
        };
        let origin_err =
            download_pack_archive_for_job(&untrusted, stage_dir.path(), &cancel, None).unwrap_err();
        assert!(origin_err.message.contains("outside the download origin"));

        server.join().unwrap();
        Ok(())
    }
}
