use crate::instances::Instance;
use anyhow::{Context, Result, bail, ensure};
use reqwest::blocking::{Client, ClientBuilder, RequestBuilder, Response};
use reqwest::{StatusCode, Url, redirect};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::json;
use sha1::{Digest, Sha1};
use sha2::Sha512;
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{self, Read, Seek, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tempfile::NamedTempFile;

fn api_base() -> String {
    crate::build_config::endpoints::modrinth_api()
}
const MAX_REQUIRED_PROJECTS: usize = 64;
const PACK_SEARCH_LIMIT: usize = 25;
// The reference model advances by 20 even though its API requests 25 hits.
const PACK_SEARCH_STEP: usize = 20;
#[cfg(test)]
const PACK_ICON_MAX_DIMENSION: u32 = 4096;
const PACK_ICON_MAX_BYTES: u64 = 16 * 1024 * 1024;
// Upper bound for any JSON body read into memory (search pages, version lists).
const MAX_JSON_BYTES: u64 = 64 * 1024 * 1024;
// Slowest transfer rate a download must sustain before its timeout expires.
const MIN_DOWNLOAD_BYTES_PER_SECOND: u64 = 256 * 1024;

#[derive(Clone, Debug, Deserialize)]
pub struct Project {
    #[serde(rename = "project_id")]
    pub id: String,
    pub title: String,
    pub description: String,
    pub author: String,
}

#[derive(Deserialize)]
struct SearchResults {
    hits: Vec<Project>,
}

#[derive(Deserialize)]
struct Version {
    id: String,
    project_id: String,
    version_number: String,
    version_type: String,
    date_published: String,
    game_versions: Vec<String>,
    loaders: Vec<String>,
    status: String,
    environment: Option<String>,
    files: Vec<VersionFile>,
    dependencies: Vec<Dependency>,
}

#[derive(Deserialize)]
struct VersionFile {
    filename: String,
    url: String,
    primary: bool,
    file_type: Option<String>,
    size: u64,
    hashes: Hashes,
}

#[derive(Deserialize)]
struct Hashes {
    sha1: String,
    sha512: String,
}

#[derive(Deserialize)]
struct Dependency {
    dependency_type: String,
    version_id: Option<String>,
    project_id: Option<String>,
    file_name: Option<String>,
}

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
    #[serde(default)]
    pub file_name: Option<String>,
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

pub fn check_updates_by_hash(
    hashes: &[String],
    algorithm: &str,
    loaders: &[String],
    game_versions: &[String],
) -> Result<HashMap<String, PackVersion>> {
    if hashes.is_empty() {
        return Ok(HashMap::new());
    }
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
        decode_pack_search(response, "Modrinth update check")?;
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
        let response = request_pack_details(client, api, project_id)?;
        if response.status() != StatusCode::NOT_FOUND {
            return Ok(PackSearchPage {
                packs: vec![decode_pack_search(response, "Modrinth project lookup")?],
                total: 1,
                next_offset: None,
                direct_match: true,
            });
        }
    }

    let response = client
        .get(format!("{api}/search"))
        .query(&[
            ("query", query),
            ("index", sort.parameter()),
            ("offset", &offset.to_string()),
            ("limit", &PACK_SEARCH_LIMIT.to_string()),
            ("facets", &filters.search_facets_for(project_type)),
        ])
        .send()
        .map_err(reqwest::Error::without_url)
        .context("A network error occurred. Could not load search results.")?;
    let result: PackSearchResponse = decode_pack_search(response, "Modrinth search")?;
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

fn decode_pack_search<T: DeserializeOwned>(response: Response, action: &str) -> Result<T> {
    ensure!(
        response.status() != StatusCode::CONFLICT,
        "Modrinth API version too old!\nPlease update Prism Launcher (Rust)!"
    );
    decode_json(response, action)
}

pub fn pack_details(project_id: &str) -> Result<PackProject> {
    validate_identifier(project_id)?;
    decode_json(
        request_pack_details(&client()?, &api_base(), project_id)?,
        "Modrinth modpack details",
    )
}

fn request_pack_details(client: &Client, api: &str, project_id: &str) -> Result<Response> {
    client
        .get(format!("{api}/project/{project_id}"))
        .send()
        .map_err(reqwest::Error::without_url)
        .context("Load Modrinth modpack details")
}

pub fn pack_versions(project_id: &str, filters: &PackFilters) -> Result<Vec<PackVersion>> {
    validate_identifier(project_id)?;
    pack_versions_at(&client()?, &api_base(), project_id, filters)
}

pub fn managed_pack_versions(project_id: &str) -> Result<Vec<PackVersion>> {
    validate_identifier(project_id)?;
    let results = get_json(
        client()?.get(format!("{}/project/{project_id}/version", api_base())),
        "Modrinth managed pack versions",
    )?;
    Ok(parse_pack_versions(results, project_id, &PackFilters::default()))
}

fn pack_versions_at(
    client: &Client,
    api: &str,
    project_id: &str,
    filters: &PackFilters,
) -> Result<Vec<PackVersion>> {
    let response = client
        .get(format!("{api}/project/{project_id}/version"))
        .query(&[("include_changelog", "false")])
        .send()
        .map_err(reqwest::Error::without_url)
        .context("Modrinth modpack versions")?;
    let results: Vec<serde_json::Value> =
        decode_pack_search(response, "Modrinth modpack versions")?;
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
    let response = pack_cdn_client()?
        .get(url)
        .timeout(Duration::from_secs(15))
        .send()
        .map_err(reqwest::Error::without_url)
        .context("Download Modrinth pack icon")?;
    ensure!(
        response.status().is_success(),
        "Modrinth pack icon download returned {}",
        response.status()
    );
    ensure!(
        response
            .content_length()
            .is_none_or(|size| size <= PACK_ICON_MAX_BYTES),
        "Modrinth pack icon exceeds the download size limit"
    );
    decode_pack_icon(response)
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

pub fn download_pack_archive(
    archive: &PackArchive,
    cancelled: &AtomicBool,
    mut progress: impl FnMut(u64, u64),
) -> Result<File> {
    let check_cancelled = || {
        ensure!(
            !cancelled.load(Ordering::Relaxed),
            "Modrinth modpack download cancelled"
        );
        Ok(())
    };
    check_cancelled()?;
    let url =
        Url::parse(&archive.url).context("Modrinth returned an invalid modpack archive URL")?;
    ensure!(
        is_pack_cdn(&url),
        "Modrinth modpack archive URL is outside the download origin"
    );
    ensure!(
        archive.size > 0,
        "Modrinth did not supply a valid modpack archive size"
    );
    let sha1 = archive.sha1.as_deref();
    let sha512 = archive.sha512.as_deref();
    ensure!(
        (sha1.is_some() || sha512.is_some())
            && sha1.is_none_or(|hash| hex_digest(hash, 40))
            && sha512.is_none_or(|hash| hex_digest(hash, 128)),
        "Modrinth did not supply valid modpack archive hashes"
    );
    let response = pack_cdn_client()?
        .get(url)
        .timeout(download_timeout(Duration::from_secs(300), archive.size))
        .send()
        .map_err(reqwest::Error::without_url)
        .context("Download Modrinth modpack archive")?;
    ensure!(
        response.status().is_success(),
        "Modrinth archive download returned {}",
        response.status()
    );
    ensure!(
        response
            .content_length()
            .is_none_or(|size| size == archive.size),
        "Modrinth archive download reported a different size"
    );
    let mut temporary =
        tempfile::tempfile().context("Create temporary Modrinth modpack archive")?;
    verify_download(
        response,
        &mut temporary,
        archive.size,
        sha1,
        sha512,
        "Modpack archive",
        |downloaded| {
            check_cancelled()?;
            progress(downloaded, archive.size);
            Ok(())
        },
    )?;
    check_cancelled()?;
    temporary
        .rewind()
        .context("Rewind the Modrinth modpack archive")?;
    Ok(temporary)
}

fn is_pack_cdn(url: &Url) -> bool {
    url.scheme() == "https"
        && url.host_str() == Some("cdn.modrinth.com")
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
}

fn pack_cdn_client() -> Result<Client> {
    shared_client(&CDN_CLIENT, "Set up the Modrinth CDN client", |builder| {
        builder.redirect(redirect::Policy::custom(|attempt| {
            if attempt.previous().len() >= 5 || !is_pack_cdn(attempt.url()) {
                attempt.error(
                    "Modrinth redirect left the download origin or exceeded the redirect limit",
                )
            } else {
                attempt.follow()
            }
        }))
    })
}

pub fn search(query: &str, minecraft: &str, loader: &str) -> Result<Vec<Project>> {
    let loader = mod_loader(loader)?;
    let minecraft = minecraft.trim();
    ensure!(!minecraft.is_empty(), "Select a Minecraft version first");
    let query = query.trim();
    let facets = json!([
        ["project_type:mod"],
        [format!("versions:{minecraft}")],
        [format!("categories:{loader}")],
        [
            "environment:client_and_server",
            "environment:client_only",
            "environment:client_only_server_optional",
            "environment:singleplayer_only",
            "environment:client_or_server",
            "environment:client_or_server_prefers_both",
            "environment:unknown"
        ],
    ])
    .to_string();
    let results: SearchResults = get_json(
        client()?.get(format!("{}/search", api_base())).query(&[
            ("query", query),
            ("facets", facets.as_str()),
            (
                "index",
                if query.is_empty() {
                    "downloads"
                } else {
                    "relevance"
                },
            ),
            ("limit", "30"),
        ]),
        "Modrinth search",
    )?;
    Ok(results.hits)
}

pub fn install(instance: &Instance, project_id: &str, loader: &str) -> Result<String> {
    let loader = mod_loader(loader)?;
    let client = client()?;
    let mut plan = InstallPlan {
        client: &client,
        minecraft: &instance.version,
        loader,
        selected: HashMap::new(),
        versions: Vec::new(),
    };
    let release = plan.latest_release(project_id)?;
    let release_number = release.version_number.clone();
    plan.add_version(release)?;
    plan.check_incompatibilities()?;

    // Stage every dependency before publishing, with the mod itself last.
    let game_dir = instance.checked_game_dir()?;
    require_directory(&game_dir)?;
    let mods = game_dir.join("mods");
    require_directory(&mods)?;
    let mut filenames = HashSet::new();
    let mut staged = Vec::new();
    for version in &plan.versions {
        let file = version.install_file()?;
        let url = admitted_download(file, &version.project_id)?;
        ensure!(
            filenames.insert(file.filename.to_ascii_lowercase()),
            "Multiple required Modrinth releases use the same file name: {}",
            file.filename
        );
        let target = mods.join(&file.filename);
        if verify_existing(&target, file)? {
            continue;
        }
        let temporary = download(&client, &mods, url, file)?;
        staged.push((temporary, target, file));
    }

    let mut installed = 0;
    for (temporary, target, file) in staged {
        match temporary.persist_noclobber(&target) {
            Ok(_) => installed += 1,
            Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => {
                let verified = verify_existing(&target, file).with_context(|| {
                    format!("Install interrupted after placing {installed} verified mod file(s)")
                })?;
                ensure!(
                    verified,
                    "Mod destination changed during installation: {}",
                    target.display()
                );
            }
            Err(error) => {
                return Err(error.error).with_context(|| {
                    format!(
                        "Could not place {} after installing {installed} verified mod file(s)",
                        target.display()
                    )
                });
            }
        }
    }
    if installed == 0 {
        Ok(format!(
            "Modrinth release {release_number} and its required dependencies are already installed"
        ))
    } else {
        Ok(format!(
            "Installed Modrinth release {release_number} ({installed} mod file(s))"
        ))
    }
}

struct InstallPlan<'a> {
    client: &'a Client,
    minecraft: &'a str,
    loader: &'a str,
    selected: HashMap<String, String>,
    versions: Vec<Version>,
}

impl InstallPlan<'_> {
    fn latest_release(&self, project_id: &str) -> Result<Version> {
        validate_identifier(project_id)?;
        let loaders = json!([self.loader]).to_string();
        let game_versions = json!([self.minecraft]).to_string();
        let versions: Vec<Version> = get_json(
            self.client
                .get(format!("{}/project/{project_id}/version", api_base()))
                .query(&[
                    ("game_versions", game_versions.as_str()),
                    ("loaders", loaders.as_str()),
                    ("include_changelog", "false"),
                ]),
            "Modrinth release lookup",
        )?;
        versions
            .into_iter()
            .filter(|version| {
                version.version_type == "release"
                    && version.status == "listed"
                    && version.compatible(self.minecraft, self.loader)
                    && version.install_file().is_ok()
            })
            .max_by(|left, right| {
                left.date_published
                    .cmp(&right.date_published)
                    .then(left.id.cmp(&right.id))
            })
            .with_context(|| {
                format!(
                    "No compatible Modrinth release for {project_id} on Minecraft {} ({})",
                    self.minecraft, self.loader
                )
            })
    }

    fn pinned_version(&self, version_id: &str, project_id: Option<&str>) -> Result<Version> {
        validate_identifier(version_id)?;
        let version: Version = get_json(
            self.client.get(format!("{}/version/{version_id}", api_base())),
            "Modrinth dependency lookup",
        )?;
        ensure!(
            version.id == version_id && project_id.is_none_or(|id| version.project_id == id),
            "Modrinth returned a different version for dependency {version_id}"
        );
        ensure!(
            matches!(version.status.as_str(), "listed" | "unlisted" | "archived")
                && version.compatible(self.minecraft, self.loader),
            "Required Modrinth version {version_id} is unavailable for Minecraft {} ({})",
            self.minecraft,
            self.loader
        );
        Ok(version)
    }

    fn add_version(&mut self, version: Version) -> Result<()> {
        if let Some(id) = self.selected.get(&version.project_id) {
            ensure!(
                id == &version.id,
                "Conflicting versions of required Modrinth project {} ({id} and {})",
                version.project_id,
                version.id
            );
            return Ok(());
        }
        ensure!(
            self.selected.len() < MAX_REQUIRED_PROJECTS,
            "Modrinth dependency list exceeds {MAX_REQUIRED_PROJECTS} projects"
        );
        version.install_file()?;
        self.selected
            .insert(version.project_id.clone(), version.id.clone());
        for dependency in version
            .dependencies
            .iter()
            .filter(|entry| entry.dependency_type == "required")
        {
            let resolved = if let Some(version_id) = dependency.version_id.as_deref() {
                if self.selected.values().any(|id| id == version_id) {
                    continue;
                }
                self.pinned_version(version_id, dependency.project_id.as_deref())
            } else if let Some(project_id) = dependency.project_id.as_deref() {
                if self.selected.contains_key(project_id) {
                    continue;
                }
                self.latest_release(project_id)
            } else {
                bail!(
                    "Modrinth release {} requires an external dependency: {}",
                    version.version_number,
                    dependency
                        .file_name
                        .as_deref()
                        .unwrap_or("no file name supplied")
                );
            };
            let resolved = resolved.with_context(|| {
                format!(
                    "Resolve a required dependency of Modrinth release {}",
                    version.version_number
                )
            })?;
            self.add_version(resolved)?;
        }
        self.versions.push(version);
        Ok(())
    }

    fn check_incompatibilities(&self) -> Result<()> {
        for version in &self.versions {
            for dependency in version
                .dependencies
                .iter()
                .filter(|entry| entry.dependency_type == "incompatible")
            {
                let conflict = if let Some(id) = &dependency.version_id {
                    self.selected.values().any(|chosen| chosen == id)
                } else {
                    dependency
                        .project_id
                        .as_ref()
                        .is_some_and(|id| self.selected.contains_key(id))
                };
                if conflict {
                    bail!(
                        "Modrinth release {} conflicts with another required mod in this install",
                        version.version_number
                    );
                }
            }
        }
        Ok(())
    }
}

impl Version {
    fn compatible(&self, minecraft: &str, loader: &str) -> bool {
        self.game_versions
            .iter()
            .any(|version| version == minecraft)
            && self.loaders.iter().any(|supported| supported == loader)
            && !matches!(
                self.environment.as_deref(),
                Some("server_only" | "server_only_client_optional" | "dedicated_server_only")
            )
    }

    fn install_file(&self) -> Result<&VersionFile> {
        let mut candidates = self.files.iter().filter(|file| {
            file.file_type.is_none() && file.filename.to_ascii_lowercase().ends_with(".jar")
        });
        let first = candidates
            .next()
            .with_context(|| format!("Modrinth version {} has no installable mod JAR", self.id))?;
        Ok(if first.primary {
            first
        } else {
            candidates.find(|file| file.primary).unwrap_or(first)
        })
    }
}

fn mod_loader(loader: &str) -> Result<&'static str> {
    match loader.trim().to_ascii_lowercase().as_str() {
        "fabric" => Ok("fabric"),
        "quilt" => Ok("quilt"),
        "forge" => Ok("forge"),
        "neoforge" | "neo forge" => Ok("neoforge"),
        "liteloader" => Ok("liteloader"),
        "rift" => Ok("rift"),
        _ => bail!("Select a mod loader for the instance before browsing mods"),
    }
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

fn admitted_download(file: &VersionFile, project_id: &str) -> Result<Url> {
    let filename = &file.filename;
    let device = super::is_windows_reserved_name(filename);
    ensure!(
        filename.len() > 4
            && !filename.starts_with('.')
            && !device
            && !filename.chars().any(|ch| ch.is_control()
                || matches!(ch, '/' | '\\' | ':' | '<' | '>' | '"' | '|' | '?' | '*')),
        "Modrinth returned an unsafe mod file name"
    );
    ensure!(
        file.size > 0 && hex_digest(&file.hashes.sha1, 40) && hex_digest(&file.hashes.sha512, 128),
        "Modrinth did not supply valid file verification data for {filename}"
    );
    let url = Url::parse(&file.url).context("Modrinth returned an invalid file URL")?;
    let mut segments = url
        .path_segments()
        .context("Modrinth file URL has no download path")?;
    ensure!(
        url.scheme() == "https"
            && url.host_str() == Some("cdn.modrinth.com")
            && url.port().is_none()
            && url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none()
            && segments.next() == Some("data")
            && segments.next() == Some(project_id)
            && segments.next() == Some("versions")
            && segments.next().is_some()
            && segments.next().is_some()
            && segments.next().is_none(),
        "Modrinth returned a file URL outside the project's CDN path"
    );
    Ok(url)
}

fn hex_digest(value: &str, length: usize) -> bool {
    value.len() == length && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn require_directory(path: &Path) -> Result<()> {
    match fs::create_dir(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            ensure!(
                fs::symlink_metadata(path)?.is_dir(),
                "Invalid mod directory {}",
                path.display()
            );
            Ok(())
        }
        Err(error) => {
            Err(error).with_context(|| format!("Create mod directory {}", path.display()))
        }
    }
}

fn verify_existing(target: &Path, file: &VersionFile) -> Result<bool> {
    let metadata = match fs::symlink_metadata(target) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error).with_context(|| format!("Inspect {}", target.display())),
    };
    ensure!(
        metadata.is_file() && metadata.len() == file.size,
        "{} already exists with different contents",
        target.display()
    );
    let existing = File::open(target).with_context(|| format!("Open {}", target.display()))?;
    verify_contents(existing, io::sink(), file).with_context(|| {
        format!(
            "{} already exists with different contents",
            target.display()
        )
    })?;
    Ok(true)
}

fn download(
    client: &Client,
    directory: &Path,
    url: Url,
    file: &VersionFile,
) -> Result<NamedTempFile> {
    let response = client
        .get(url)
        .timeout(download_timeout(Duration::from_secs(180), file.size))
        .send()
        .with_context(|| format!("Download {} from Modrinth", file.filename))?;
    ensure!(
        response.status().is_success(),
        "Modrinth returned {} while downloading {}",
        response.status(),
        file.filename
    );
    ensure!(
        response
            .content_length()
            .is_none_or(|size| size == file.size),
        "Modrinth download reported a different size for {}",
        file.filename
    );
    let mut temporary = NamedTempFile::new_in(directory)?;
    verify_contents(response, temporary.as_file_mut(), file)
        .with_context(|| format!("Verify Modrinth download {}", file.filename))?;
    temporary.as_file().sync_all()?;
    Ok(temporary)
}

fn verify_contents(source: impl Read, output: impl Write, file: &VersionFile) -> Result<()> {
    verify_download(
        source,
        output,
        file.size,
        Some(&file.hashes.sha1),
        Some(&file.hashes.sha512),
        "Mod",
        |_| Ok(()),
    )
}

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
    Ok(crate::system::http::client_builder(
        crate::system::http::configured_timeout().max(Duration::from_secs(30)),
    )?
    .https_only(true))
}

/// `base` plus enough time to move `size` bytes at `MIN_DOWNLOAD_BYTES_PER_SECOND`.
/// reqwest's per-request timeout covers the whole body, so a flat limit would
/// abort large downloads on slow connections.
fn download_timeout(base: Duration, size: u64) -> Duration {
    base.saturating_add(Duration::from_secs(size / MIN_DOWNLOAD_BYTES_PER_SECOND))
}

fn get_json<T: DeserializeOwned>(request: RequestBuilder, action: &str) -> Result<T> {
    let response = request
        .send()
        .map_err(reqwest::Error::without_url)
        .with_context(|| action.to_owned())?;
    decode_json(response, action)
}

fn decode_json<T: DeserializeOwned>(response: Response, action: &str) -> Result<T> {
    let status = response.status();
    ensure!(status.is_success(), "{action} failed ({status})");
    let body = crate::system::http::read_limited_bytes(response, MAX_JSON_BYTES, None)
        .with_context(|| format!("Read response for {action}"))?;
    serde_json::from_slice(&body).with_context(|| format!("Read response for {action}"))
}

#[cfg(test)]
mod tests {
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

    fn file(bytes: &[u8]) -> VersionFile {
        VersionFile {
            filename: "mod.jar".to_owned(),
            url: "https://cdn.modrinth.com/data/pr0j3ct0/versions/r3l3ase0/mod.jar".to_owned(),
            size: bytes.len() as u64,
            primary: true,
            file_type: None,
            hashes: Hashes {
                sha1: format!("{:x}", Sha1::digest(bytes)),
                sha512: format!("{:x}", Sha512::digest(bytes)),
            },
        }
    }

    #[test]
    fn accepts_only_project_downloads_with_safe_paths_and_hashes() {
        let mut file = file(b"mod data");
        assert!(admitted_download(&file, "pr0j3ct0").is_ok());
        assert!(admitted_download(&file, "wrong_project").is_err());
        assert!(verify_contents(&b"mod data"[..], io::sink(), &file).is_ok());
        assert!(verify_contents(&b"bad data"[..], io::sink(), &file).is_err());
        file.filename = "../mod.jar".to_owned();
        assert!(admitted_download(&file, "pr0j3ct0").is_err());
        for name in ["COM0.jar", "lpt9.jar", "NUL.tar.jar", "COM\u{b9}.jar"] {
            file.filename = name.to_owned();
            assert!(admitted_download(&file, "pr0j3ct0").is_err(), "{name}");
        }
        file.filename = "COM10.jar".to_owned();
        assert!(admitted_download(&file, "pr0j3ct0").is_ok());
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
    fn download_timeout_grows_with_size() {
        let base = Duration::from_secs(300);
        assert_eq!(download_timeout(base, 0), base);
        assert_eq!(
            download_timeout(base, 100 * MIN_DOWNLOAD_BYTES_PER_SECOND),
            Duration::from_secs(400)
        );
    }

    #[test]
    fn detects_conflicting_destination_contents() -> Result<()> {
        let root = tempfile::tempdir()?;
        let filename = root.path().join("mod.jar");
        let file = file(b"mod data");
        assert!(!verify_existing(&filename, &file)?);
        fs::write(&filename, b"mod data")?;
        assert!(verify_existing(&filename, &file)?);
        fs::write(&filename, b"bad data")?;
        assert!(verify_existing(&filename, &file).is_err());
        Ok(())
    }
}
