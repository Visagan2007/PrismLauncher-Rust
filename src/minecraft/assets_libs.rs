use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::LowerHex;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use md5::Md5;
use regex::Regex;
use reqwest::Url;
use reqwest::blocking::{Client, ClientBuilder, Response};
use reqwest::redirect::Policy;
use sha1::digest::Output;
use sha1::{Digest, Sha1};
use tempfile::NamedTempFile;
use zip::ZipArchive;

use crate::forge::PreparedForge;
use crate::system::download_servers::{self, ASSETS as DEFAULT_RESOURCE_BASE};
use crate::system::http::{
    self, DigestKind, DownloadJobOptions, DynamicClientCache, ExpectedHash, TransferError,
};
use crate::system::progress::{TaskProgress, TaskStepHandle};

use super::library_order::{self, LibraryKind, ordered_libraries};
use super::models::{
    AssetIndex, AssetIndexDownload, AssetObject, Download, Library, LibraryDownload, LoaderProfile,
    Logging, MavenCoordinate, MavenLibrary, Platform, Rule, RuleAction,
};
use super::offline::OfflineFiles;
use super::{DOWNLOAD_ATTEMPTS, MAVEN_LIBRARY_LIMIT, METADATA_LIMIT, NATIVE_FILE_LIMIT};

fn minecraft_download_builder() -> Result<ClientBuilder> {
    // Concurrent assets share one HTTP/2 connection. Leave enough receive
    // credit for multi-megabyte files while window updates are in flight.
    Ok(http::download_client_builder()?
        .http2_initial_connection_window_size(32 * 1024 * 1024)
        .http2_initial_stream_window_size(8 * 1024 * 1024))
}

pub(super) fn download_client() -> Result<Client> {
    static CLIENT: DynamicClientCache = DynamicClientCache::new();
    CLIENT
        .get_or_init(|| {
            let builder = minecraft_download_builder()?;
            #[cfg(not(test))]
            let builder = builder.https_only(true);
            builder
                .redirect(Policy::custom(|attempt| {
                    let scoped_redirect = attempt.previous().first().is_some_and(|origin| {
                        lwjgl_download_redirect(origin, attempt.url())
                            || archive_snapshot_redirect(origin, attempt.url())
                    });
                    if attempt.previous().len() >= 5
                        || !(trusted_download(attempt.url()) || scoped_redirect)
                    {
                        attempt.error("Unexpected Minecraft download redirect")
                    } else {
                        attempt.follow()
                    }
                }))
                .build()
                .context("Initialize Minecraft downloads")
        })
        .map(|client| client.as_ref().clone())
}

#[cfg(test)]
fn is_test_loopback(url: &Url) -> bool {
    url.scheme() == "http"
        && url.username().is_empty()
        && url.password().is_none()
        && matches!(url.host_str(), Some("127.0.0.1" | "localhost" | "[::1]"))
}

pub(super) fn trusted_download(url: &Url) -> bool {
    #[cfg(test)]
    if is_test_loopback(url) {
        return true;
    }
    public_https(url)
        && (archive_snapshot_path(url).is_some()
            || lwjgl_github_path(url).is_some()
            || url.host_str() == Some("files.prismlauncher.org") && url.path().starts_with("/maven/")
            || matches!(
            url.host_str(),
            Some(
                "piston-meta.mojang.com"
                    | "piston-data.mojang.com"
                    | "launchermeta.mojang.com"
                    | "launcher.mojang.com"
                    | "libraries.minecraft.net"
                    | "resources.download.minecraft.net"
                    | "meta.fabricmc.net"
                    | "maven.fabricmc.net"
                    | "meta.quiltmc.org"
                    | "maven.quiltmc.org"
                    | "maven.neoforged.net"
                    | "maven.minecraftforge.net"
                    | "files.minecraftforge.net"
                    | "dl.liteloader.com"
                    | "repo.maven.apache.org"
                    | "repo1.maven.org"
                    | "build.lwjgl.org"
            )
        ))
}

fn archive_snapshot_path(url: &Url) -> Option<&str> {
    if url.host_str() != Some("archive.org") || !public_https(url) {
        return None;
    }
    let item = url.path().strip_prefix("/download/")?;
    let (collection, file) = item.split_once('/')?;
    (collection == "assets.minecraft.net-2013-11-13" && file.ends_with(".jar")).then_some(item)
}

fn archive_snapshot_redirect(origin: &Url, target: &Url) -> bool {
    let Some(item) = archive_snapshot_path(origin) else { return false };
    public_https(target)
        && target.host_str().is_some_and(|host| host.ends_with(".archive.org"))
        && target.path().split_once("/items/").is_some_and(|(_, file)| file == item)
}

fn public_https(url: &Url) -> bool {
    url.scheme() == "https"
        && url.username().is_empty()
        && url.password().is_none()
        && url.port_or_known_default() == Some(443)
}

fn lwjgl_github_path(url: &Url) -> Option<(&str, &str, &str)> {
    if url.host_str() != Some("github.com") {
        return None;
    }
    let mut parts = url.path().trim_start_matches('/').splitn(4, '/');
    let (owner, repo, action, rest) = (parts.next()?, parts.next()?, parts.next()?, parts.next()?);
    match (owner, repo, action) {
        ("MinecraftMachina", "lwjgl" | "lwjgl3", "releases")
        | ("timoreo22", "lwjgl-freetype", "releases") if rest.starts_with("download/") => {
            Some((owner, repo, rest))
        }
        ("theofficialgman", "lwjgl3-binaries-arm32" | "lwjgl3-binaries-arm64", "raw")
        | ("r58Playz", "jinput-m1", "raw") => Some((owner, repo, rest)),
        _ => None,
    }
}

fn lwjgl_download_redirect(origin: &Url, destination: &Url) -> bool {
    let Some((owner, repo, rest)) = lwjgl_github_path(origin) else {
        return false;
    };
    public_https(origin) && public_https(destination)
        && if rest.starts_with("download/") {
            destination.host_str() == Some("release-assets.githubusercontent.com")
                && destination.path().starts_with("/github-production-release-asset/")
        } else {
            destination.host_str() == Some("raw.githubusercontent.com")
                && destination.path() == format!("/{owner}/{repo}/{rest}")
        }
}

pub(super) fn parse_download_url(url: &str) -> Result<Url> {
    let url = Url::parse(url).context("Parse Minecraft download URL")?;
    ensure!(
        trusted_download(&url),
        "Unrecognized Minecraft download URL {url}"
    );
    Ok(url)
}

fn get_response(client: &Client, url: &Url) -> Result<Response> {
    client.get(url.clone())
        .send()
        .and_then(Response::error_for_status)
        .with_context(|| format!("Download {url}"))
}

/// Reads a JSON file through a size cap in one buffered pass. Handing a bare
/// `File` to `serde_json::from_reader` costs a syscall per byte.
pub(super) fn read_json_file<T: serde::de::DeserializeOwned>(path: &Path, limit: u64) -> Result<T> {
    let file = File::open(path).with_context(|| format!("Open {}", path.display()))?;
    let cap = file
        .metadata()
        .ok()
        .and_then(|meta| usize::try_from(meta.len().min(limit)).ok())
        .unwrap_or(0);
    let mut body = Vec::with_capacity(cap);
    file.take(limit + 1)
        .read_to_end(&mut body)
        .with_context(|| format!("Read {}", path.display()))?;
    ensure!(
        body.len() as u64 <= limit,
        "{} exceeds the size limit",
        path.display()
    );
    serde_json::from_slice(&body).with_context(|| format!("Parse {}", path.display()))
}

pub(super) fn fetch_json<T: serde::de::DeserializeOwned>(client: &Client, url: &str) -> Result<T> {
    use crate::system::http_cache::{self, Family, CATALOG_MODE};
    http_cache::request(Family::General, client.get(parse_download_url(url)?), METADATA_LIMIT, CATALOG_MODE, None,
        http_cache::success, |body| serde_json::from_slice(body).with_context(|| format!("Parse metadata {url}")))
}

pub(super) fn extend_url<'a>(
    base: &str,
    parts: impl IntoIterator<Item = &'a str>,
) -> Result<Url> {
    let mut url = Url::parse(base).context("Parse Minecraft URL prefix")?;
    ensure!(
        url.query().is_none() && url.fragment().is_none(),
        "Invalid Minecraft URL prefix {base}"
    );
    url.path_segments_mut()
        .map_err(|_| anyhow::anyhow!("Invalid Minecraft URL prefix {base}"))?
        .pop_if_empty()
        .extend(parts);
    Ok(url)
}

fn get_maven_sha1(client: &Client, url: &Url) -> Result<String> {
    let checksum_url = parse_download_url(&format!("{url}.sha1"))?;
    request_maven_sha1(client, &checksum_url, None)
}

fn read_maven_sha1(reader: impl Read) -> Result<String> {
    let mut body = String::new();
    reader.take(1025).read_to_string(&mut body)?;
    ensure!(
        body.len() <= 1024,
        "Maven library checksum exceeds the size limit"
    );
    let hash = body
        .split_ascii_whitespace()
        .next()
        .context("Maven library checksum is empty")?;
    check_hash(hash)?;
    Ok(hash.to_string())
}

pub(super) fn checksum_sidecar(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(".sha1");
    PathBuf::from(name)
}

fn loader_library_path(coordinate: &MavenCoordinate<'_>, destination: &Path) -> PathBuf {
    let file = coordinate.file_name();
    destination.join(
        coordinate
            .directory_parts()
            .chain([file.as_str()])
            .collect::<PathBuf>(),
    )
}

fn trusted_loader_repo(url: &Url) -> bool {
    #[cfg(test)]
    if is_test_loopback(url) {
        return true;
    }
    match url.host_str() {
        Some(
            "maven.fabricmc.net"
                | "maven.quiltmc.org"
                | "repo.maven.apache.org"
                | "repo1.maven.org"
                | "libraries.minecraft.net"
                | "dl.liteloader.com"
                | "maven.minecraftforge.net"
        ) => true,
        Some("maven.neoforged.net") => url.path().starts_with("/releases/"),
        Some("files.minecraftforge.net" | "files.prismlauncher.org") => url.path().starts_with("/maven/"),
        _ => false,
    }
}

fn fetch_maven_sha1_transfer(
    client: &Client,
    url: &Url,
    cancelled: &AtomicBool,
) -> std::result::Result<String, TransferError> {
    if cancelled.load(Ordering::Relaxed) {
        return Err(TransferError::cancelled(Some(url)));
    }
    let checksum_url = parse_download_url(&format!("{url}.sha1"))
        .map_err(|err| TransferError::from_anyhow(Some(url), err))?;
    request_maven_sha1(client, &checksum_url, Some(cancelled)).map_err(|error| {
        if cancelled.load(Ordering::Relaxed) { TransferError::cancelled(Some(&checksum_url)) }
        else { TransferError::from_anyhow(Some(&checksum_url), error) }
    })
}

pub(crate) fn request_maven_sha1(client: &Client, checksum_url: &Url, cancelled: Option<&AtomicBool>) -> Result<String> {
    use crate::system::http_cache::{self, Family, CacheMode};
    http_cache::request(Family::General, client.get(checksum_url.clone()), 1024, CacheMode::Revalidate, cancelled,
        |response| {
            let status = response.status();
            if status.is_success() { return Ok(()); }
            let retry_after = (status.as_u16() == 429).then(|| response.headers()
                .get(reqwest::header::RETRY_AFTER).and_then(|value| value.to_str().ok()).and_then(http::parse_retry_after)).flatten();
            Err(TransferError::from_http_status(Some(checksum_url), status, retry_after).into())
        }, |body| read_maven_sha1(body))
}

fn resolve_loader_url(lib: &MavenLibrary, coordinate: &MavenCoordinate<'_>) -> Result<Url> {
    let url = if let Some(absolute) = lib.absolute_url.as_deref().filter(|url| !url.trim().is_empty()) {
        parse_download_url(absolute.trim())?
    } else {
        let file = coordinate.file_name();
        let raw_url = lib.url.trim();
        let normalized_base = if raw_url.is_empty() {
            crate::build_config::endpoints::minecraft_libraries_cdn()
        } else if let Some(rest) = raw_url.strip_prefix("http://repo.maven.apache.org/") {
            format!("https://repo.maven.apache.org/{rest}")
        } else {
            raw_url.to_owned()
        };
        extend_url(&normalized_base, coordinate.directory_parts().chain([file.as_str()]))?
    };
    ensure!(
        trusted_loader_repo(&url) && url.query().is_none() && url.fragment().is_none(),
        "Unsupported loader library source for {}", lib.name
    );
    Ok(url)
}

fn install_loader_library(
    client: &Client,
    lib: &MavenLibrary,
    coordinate: &MavenCoordinate<'_>,
    path: &Path,
    cancelled: &AtomicBool,
) -> Result<()> {
    check_cancelled(cancelled)?;
    let url = resolve_loader_url(lib, coordinate)?;
    let limit = lib
        .size
        .unwrap_or(MAVEN_LIBRARY_LIMIT)
        .min(MAVEN_LIBRARY_LIMIT);
    // Profiles without checksums (Quilt / LiteLoader) would otherwise cost one request
    // per library on every launch, and could not launch offline at all.
    // The checksum fetched at install time is kept beside the jar.
    let sidecar = checksum_sidecar(path);
    let lite_loader = url.host_str() == Some("dl.liteloader.com");
    if lib.sha1.is_none()
        && lib.hint.as_deref() != Some("always-stale")
        && (!lite_loader || lib.md5.is_none())
        && let Ok(hash) = File::open(&sidecar)
            .map_err(anyhow::Error::from)
            .and_then(read_maven_sha1)
        && matching_file::<Sha1>(path, &hash, lib.size, limit, cancelled)?
    {
        return Ok(());
    }
    if lite_loader && lib.sha1.is_none() {
        let expected_md5 = lib
            .md5
            .as_deref()
            .filter(|h| h.len() == 32 && h.bytes().all(|b| b.is_ascii_hexdigit()))
            .with_context(|| format!("LiteLoader artifact {} has no MD5 checksum", lib.name))?;
        if matching_file::<Md5>(path, expected_md5, lib.size, limit, cancelled)? {
            return Ok(());
        }
        let computed_sha1 = verified_download_md5(
            client,
            url.as_ref(),
            expected_md5,
            lib.size,
            limit,
            path,
            cancelled,
        )
        .with_context(|| format!("Install LiteLoader library {}", lib.name))?;
        let _ = fs::write(&sidecar, &computed_sha1);
        return Ok(());
    }
    let hash = match &lib.sha1 {
        Some(hash) => Cow::Borrowed(hash.as_str()),
        None => Cow::Owned(
            get_maven_sha1(client, &url)
                .with_context(|| format!("Read the checksum for {}", lib.name))?,
        ),
    };
    verified_download(
        client,
        url.as_ref(),
        &hash,
        lib.size,
        limit,
        path,
        cancelled,
    )
    .with_context(|| format!("Install loader library {}", lib.name))?;
    if lib.sha1.is_none() {
        // Only a cache of what was just verified; failing to store it costs
        // a request next launch, nothing more.
        let _ = fs::write(&sidecar, hash.as_bytes());
    }
    Ok(())
}

pub(super) fn segment(value: &str) -> Result<&str> {
    ensure!(
        !value.is_empty()
            && value != "."
            && value != ".."
            && !value.contains(['/', '\\', ':', '\0']),
        "Invalid Minecraft file path component {value:?}"
    );
    Ok(value)
}

pub(super) fn relative(value: &str) -> Result<PathBuf> {
    value.split('/').map(segment).collect()
}

fn check_hash(hash: &str) -> Result<()> {
    ensure!(
        hash.len() == 40 && hash.bytes().all(|byte| byte.is_ascii_hexdigit()),
        "Invalid Minecraft SHA-1 digest"
    );
    Ok(())
}

pub(super) fn check_cancelled(cancelled: &AtomicBool) -> Result<()> {
    ensure!(!cancelled.load(Ordering::Relaxed), "Launch was canceled");
    Ok(())
}

fn matching_file<D: Digest>(
    path: &Path,
    hash: &str,
    size: Option<u64>,
    limit: u64,
    cancelled: &AtomicBool,
) -> Result<bool>
where
    Output<D>: LowerHex,
{
    let mut file = match File::open(path) {
        Ok(file) => file,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(err) => return Err(err).with_context(|| format!("Open {}", path.display())),
    };
    let info = file.metadata()?;
    if !info.is_file() || info.len() > limit || size.is_some_and(|size| size != info.len()) {
        return Ok(false);
    }
    let (length, actual_hash) = copy_digest::<D>(&mut file, &mut io::sink(), limit, cancelled)?;
    Ok(size.is_none_or(|size| size == length) && actual_hash.eq_ignore_ascii_case(hash))
}

pub(super) fn has_verified_sha1(
    path: &Path, hash: &str, size: Option<u64>, limit: u64, cancelled: &AtomicBool,
) -> Result<bool> {
    check_hash(hash)?;
    matching_file::<Sha1>(path, hash, size, limit, cancelled)
}

pub(super) fn has_verified_download(path: &Path, file: &Download, cancelled: &AtomicBool) -> Result<bool> {
    has_verified_sha1(path, &file.sha1, Some(file.size), file.size, cancelled)
}

pub(crate) fn copy_hash(
    reader: &mut impl Read,
    writer: &mut impl Write,
    limit: u64,
    cancelled: &AtomicBool,
) -> Result<(u64, String)> {
    copy_digest::<Sha1>(reader, writer, limit, cancelled)
}

fn copy_digest<D: Digest>(
    reader: &mut impl Read,
    writer: &mut impl Write,
    limit: u64,
    cancelled: &AtomicBool,
) -> Result<(u64, String)>
where
    Output<D>: LowerHex,
{
    let mut hash = D::new();
    let mut length = 0u64;
    let mut buffer = [0u8; 64 * 1024];
    loop {
        check_cancelled(cancelled)?;
        let read = match reader.read(&mut buffer) {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            result => result?,
        };
        if read == 0 {
            break;
        }
        length += read as u64;
        ensure!(
            length <= limit,
            "Minecraft download exceeds the expected size"
        );
        hash.update(&buffer[..read]);
        writer.write_all(&buffer[..read])?;
    }
    Ok((length, format!("{:x}", hash.finalize())))
}

pub(super) fn download(
    client: &Client,
    source: &Download,
    path: &Path,
    cancelled: &AtomicBool,
) -> Result<()> {
    download_with_progress(client, source, path, cancelled, None, "Download")
}

pub(super) fn download_with_progress(
    client: &Client,
    source: &Download,
    path: &Path,
    cancelled: &AtomicBool,
    progress: Option<&Arc<TaskProgress>>,
    job_name: &str,
) -> Result<()> {
    download_with_retry_limit(
        client,
        source,
        path,
        cancelled,
        progress,
        job_name,
        http::configured_retry_limit(),
    )
}

fn download_with_retry_limit(
    client: &Client,
    source: &Download,
    path: &Path,
    cancelled: &AtomicBool,
    progress: Option<&Arc<TaskProgress>>,
    job_name: &str,
    retry_limit: u32,
) -> Result<()> {
    check_cancelled(cancelled)?;
    check_hash(&source.sha1)?;
    if matching_file::<Sha1>(path, &source.sha1, Some(source.size), source.size, cancelled)? {
        return Ok(());
    }
    let Some(p) = progress else {
        return fetch_and_publish(
            client,
            &source.url,
            &source.sha1,
            Some(source.size),
            source.size,
            path,
            cancelled,
        );
    };
    let url = parse_download_url(&source.url)?;
    let item = [(url, path, source.sha1.as_str(), source.size)];
    let mut options = DownloadJobOptions::new(job_name, true);
    options.workers = 1;
    options.max_tries = retry_limit;
    http::run_download_job(
        &item,
        options,
        Some(p),
        cancelled,
        |(u, _, _, _)| Some(u.clone()),
        |(u, dest, sha1, size), step, cancel| {
            stream_verified_to_file(
                client,
                u,
                Some(ExpectedHash {
                    kind: DigestKind::Sha1,
                    hex: sha1,
                }),
                Some(*size),
                *size,
                dest,
                cancel,
                Some(step),
                None,
            )
        },
    )
}

/// Streams a single HTTP response directly into a temp file in `destination`'s parent,
/// verifying expected size/checksum without an internal retry loop (`run_download_job` owns retries).
#[allow(clippy::too_many_arguments)]
fn stream_verified_to_file(
    client: &Client,
    url: &Url,
    expected_hash: Option<ExpectedHash<'_>>,
    expected_size: Option<u64>,
    limit: u64,
    destination: &Path,
    cancelled: &AtomicBool,
    step: Option<&TaskStepHandle>,
    mirror: Option<&Url>,
) -> std::result::Result<(), TransferError> {
    if cancelled.load(Ordering::Relaxed) {
        return Err(TransferError::cancelled(Some(url)));
    }
    if !mirror.map_or_else(|| trusted_download(url), |base| download_servers::serves(base, url)) {
        return Err(TransferError::new(
            Some(url),
            format!("Unrecognized Minecraft download URL {url}"),
        ));
    }
    let parent = destination
        .parent()
        .context("Minecraft download path has no parent")
        .map_err(|err| TransferError::from_anyhow(Some(url), err))?;
    fs::create_dir_all(parent).map_err(|err| TransferError::from_anyhow(Some(url), err.into()))?;
    let mut file =
        NamedTempFile::new_in(parent).map_err(|err| TransferError::from_anyhow(Some(url), err.into()))?;
    let response = client
        .get(url.clone())
        .send()
        .map_err(|err| TransferError::from_reqwest(Some(url), err))?;
    let status = response.status();
    if !status.is_success() {
        let retry_after = (status.as_u16() == 429)
            .then(|| {
                response
                    .headers()
                    .get(reqwest::header::RETRY_AFTER)
                    .and_then(|v| v.to_str().ok())
                    .and_then(http::parse_retry_after)
            })
            .flatten();
        return Err(TransferError::from_http_status(
            Some(url),
            status,
            retry_after,
        ));
    }
    http::stream_to_file(
        response,
        &mut file,
        limit,
        expected_size,
        expected_hash,
        Some(cancelled),
        step,
    )
    .map_err(|err| TransferError::from_anyhow(Some(url), err))?;
    if cancelled.load(Ordering::Relaxed) {
        return Err(TransferError::cancelled(Some(url)));
    }
    file.persist(destination)
        .with_context(|| format!("Store {}", destination.display()))
        .map_err(|err| TransferError::from_anyhow(Some(url), err))?;
    Ok(())
}

pub(crate) fn verified_download(
    client: &Client,
    url: &str,
    hash: &str,
    size: Option<u64>,
    limit: u64,
    path: &Path,
    cancelled: &AtomicBool,
) -> Result<()> {
    check_cancelled(cancelled)?;
    check_hash(hash)?;
    if matching_file::<Sha1>(path, hash, size, limit, cancelled)? {
        return Ok(());
    }
    fetch_and_publish(client, url, hash, size, limit, path, cancelled)
}

fn fetch_and_publish(
    client: &Client,
    url: &str,
    hash: &str,
    size: Option<u64>,
    limit: u64,
    path: &Path,
    cancelled: &AtomicBool,
) -> Result<()> {
    check_cancelled(cancelled)?;
    let url = parse_download_url(url)?;
    let parent = path
        .parent()
        .context("Minecraft download path has no parent")?;
    fs::create_dir_all(parent)?;
    // A launch pulls thousands of small files, so one dropped connection should
    // not throw the whole launch away. A partial file never reaches `path`: it
    // lives in a temporary file that is removed on failure.
    let mut attempt = 1;
    let file = loop {
        check_cancelled(cancelled)?;
        match fetch_verified(client, &url, hash, size, limit, parent, cancelled) {
            Ok(file) => break file,
            Err(error)
                if attempt >= DOWNLOAD_ATTEMPTS
                    || cancelled.load(Ordering::Relaxed)
                    || permanent_http_error(&error) =>
            {
                return Err(error);
            }
            Err(_) => {
                thread::sleep(Duration::from_millis(400 * u64::from(attempt)));
                attempt += 1;
            }
        }
    };
    check_cancelled(cancelled)?;
    file.persist(path)
        .with_context(|| format!("Store {}", path.display()))?;
    Ok(())
}

fn permanent_http_error(error: &anyhow::Error) -> bool {
    use reqwest::StatusCode;

    error
        .downcast_ref::<reqwest::Error>()
        .and_then(reqwest::Error::status)
        .is_some_and(|status| {
            status.is_client_error()
                && status != StatusCode::REQUEST_TIMEOUT
                && status != StatusCode::TOO_MANY_REQUESTS
        })
}

/// Downloads `url` into a new temporary file in `dir` and checks it against
/// the expected size and SHA-1.
fn fetch_verified(
    client: &Client,
    url: &Url,
    hash: &str,
    size: Option<u64>,
    limit: u64,
    dir: &Path,
    cancelled: &AtomicBool,
) -> Result<NamedTempFile> {
    let mut file = NamedTempFile::new_in(dir)?;
    let body = get_response(client, url)?;
    ensure!(
        body.status().is_success(),
        "Unexpected download response for {url}"
    );
    http::stream_to_file(
        body,
        &mut file,
        limit,
        size,
        Some(ExpectedHash { kind: DigestKind::Sha1, hex: hash }),
        Some(cancelled),
        None,
    )
    .with_context(|| format!("Verify Minecraft download {url}"))?;
    Ok(file)
}

fn verified_download_md5(
    client: &Client,
    url: &str,
    expected_md5: &str,
    size: Option<u64>,
    limit: u64,
    path: &Path,
    cancelled: &AtomicBool,
) -> Result<String> {
    check_cancelled(cancelled)?;
    let url = parse_download_url(url)?;
    let parent = path
        .parent()
        .context("Minecraft download path has no parent")?;
    fs::create_dir_all(parent)?;
    let mut file = NamedTempFile::new_in(parent)?;
    let mut body = get_response(client, &url)?;
    ensure!(
        body.status().is_success(),
        "Unexpected download response for {url}"
    );
    let mut md5 = Md5::new();
    let mut sha1 = Sha1::new();
    let mut length = 0u64;
    let mut buffer = [0u8; 64 * 1024];
    loop {
        check_cancelled(cancelled)?;
        let read = match body.read(&mut buffer) {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            result => result?,
        };
        if read == 0 {
            break;
        }
        length += read as u64;
        ensure!(length <= limit, "Minecraft download exceeds the expected size");
        md5.update(&buffer[..read]);
        sha1.update(&buffer[..read]);
        file.write_all(&buffer[..read])?;
    }
    let actual_md5 = format!("{:x}", md5.finalize());
    ensure!(
        size.is_none_or(|size| size == length) && actual_md5.eq_ignore_ascii_case(expected_md5),
        "Minecraft download failed its MD5 integrity check: {url}"
    );
    let actual_sha1 = format!("{:x}", sha1.finalize());
    check_cancelled(cancelled)?;
    file.persist(path)
        .with_context(|| format!("Store {}", path.display()))?;
    Ok(actual_sha1)
}

pub(super) fn allowed(rules: Option<&[Rule]>, platform: &Platform) -> Result<bool> {
    allowed_with_features(rules, platform, &[])
}

fn os_version_matches(pattern: &str, version: &str) -> Result<bool> {
    const MAX_CACHED_REGEXES: usize = 64;
    static CACHE: LazyLock<Mutex<HashMap<String, Regex>>> =
        LazyLock::new(|| Mutex::new(HashMap::new()));
    if let Ok(guard) = CACHE.lock()
        && let Some(re) = guard.get(pattern)
    {
        return Ok(re.is_match(version));
    }
    let compiled = Regex::new(pattern).context("Invalid Minecraft OS version rule")?;
    let matched = compiled.is_match(version);
    if let Ok(mut guard) = CACHE.lock() {
        if guard.len() >= MAX_CACHED_REGEXES {
            guard.clear();
        }
        guard.insert(pattern.to_owned(), compiled);
    }
    Ok(matched)
}

pub(super) fn allowed_with_features(
    rules: Option<&[Rule]>,
    platform: &Platform,
    features: &[&str],
) -> Result<bool> {
    let Some(rules) = rules else { return Ok(true) };
    let mut allowed = false;
    for rule in rules {
        if rule
            .features
            .iter()
            .any(|(feature, enabled)| features.contains(&feature.as_str()) != *enabled)
        {
            continue;
        }
        if let Some(os) = &rule.os {
            if os.name.as_deref().is_some_and(|name| !os_matches(name, platform))
                || os.arch.as_deref().is_some_and(|arch| arch != platform.arch)
            {
                continue;
            }
            if let Some(pattern) = &os.version
                && !os_version_matches(pattern, &platform.version)?
            {
                continue;
            }
        }
        allowed = matches!(rule.action, RuleAction::Allow);
    }
    Ok(allowed)
}

fn native_arch(arch: &str) -> &str {
    match arch {
        "aarch64" | "arm64" => "arm64",
        "arm" | "arm32" | "armv7l" => "arm32",
        "32" | "i386" | "i686" | "x86" => "x86",
        "64" | "x64" | "x86_64" | "x86-64" | "amd64" => "x64",
        arch => arch,
    }
}

fn os_matches(name: &str, platform: &Platform) -> bool {
    let (os, arch) = name.split_once('-').map_or((name, None), |(os, arch)| (os, Some(arch)));
    let same_os = os == platform.name || matches!((os, platform.name), ("macos", "osx") | ("osx", "macos"));
    same_os && arch.is_none_or(|arch| native_arch(arch) == native_arch(&platform.arch))
}

fn native_artifact_matches(name: &str, platform: &Platform) -> bool {
    let mut parts = name.split(':');
    let group = parts.next().unwrap_or_default();
    let artifact = parts.next().unwrap_or_default();
    let classifier = parts.nth(1).and_then(|classifier| classifier.strip_prefix("natives-"))
        .or_else(|| match (group, artifact.split_once("-natives-")) {
            ("org.lwjgl", Some((_, native))) => Some(native),
            _ => None,
        });
    let Some(classifier) = classifier else { return true };
    let classifier = classifier.split('@').next().unwrap_or(classifier);
    let classifier = classifier.strip_suffix("-patch").unwrap_or(classifier);
    os_matches(classifier, platform)
        && (classifier.contains('-') || native_arch(&platform.arch) == "x64")
}

#[derive(Clone, Copy)]
pub(super) struct NativeDestination<'a> {
    pub(super) directory: &'a Path,
    pub(super) java_major: u32,
}

type NativeArchiveHandler<'a> = dyn FnMut(&Path, &[String]) -> Result<()> + 'a;

pub(super) enum LaunchLibrary<'a> {
    Mojang(&'a Library),
    Loader(&'a MavenLibrary),
    Prepared { name: &'a str, path: &'a Path },
    Local { name: &'a str, path: &'a Path },
}

pub(super) enum PatchLibrary {
    Mojang(Library),
    Loader(MavenLibrary),
    Local { name: String, path: PathBuf, rules: Option<Vec<super::models::Rule>> },
}

impl PatchLibrary {
    fn applies_to(&self, platform: &Platform) -> Result<bool> {
        let (name, rules) = match self {
            Self::Mojang(library) if !library.natives.is_empty() => {
                // These archives declare their OS classifiers separately.
                return allowed(library.rules.as_deref(), platform);
            }
            Self::Mojang(library) => (&library.name, &library.rules),
            Self::Loader(library) => (&library.name, &library.rules),
            Self::Local { name, rules, .. } => (name, rules),
        };
        Ok(allowed(rules.as_deref(), platform)? && native_artifact_matches(name, platform))
    }
}

pub(super) fn parse_patch_libraries(
    values: &[serde_json::Value],
    instance_libraries: &Path,
) -> Result<Vec<PatchLibrary>> {
    let mut parsed = Vec::with_capacity(values.len());
    for value in values {
        if value["MMC-hint"].as_str() == Some("local") {
            let name = value["name"].as_str().unwrap_or_default().to_owned();
            let filename = match value["MMC-filename"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty()) {
                Some(filename) => filename.to_owned(),
                None => MavenCoordinate::parse(&name).context("Local patch library is missing MMC-filename")?.file_name(),
            };
            let path = instance_libraries.join(relative(&filename)?);
            let rules = value.get("rules").map(|value| serde_json::from_value(value.clone())).transpose()?;
            parsed.push(PatchLibrary::Local { name, path, rules });
            continue;
        }
        if value.get("downloads").is_some() {
            let mut lib: Library = serde_json::from_value(value.clone())
                .context("Parse Mojang-format patch library")?;
            lib.fill_missing_download_paths()?;
            parsed.push(PatchLibrary::Mojang(lib));
        } else {
            let lib: MavenLibrary = serde_json::from_value(value.clone())
                .context("Parse Maven-format patch library")?;
            parsed.push(PatchLibrary::Loader(lib));
        }
    }
    Ok(parsed)
}

pub(super) fn install_patch_libraries_with_progress(
    client: &Client,
    libraries: &[PatchLibrary],
    destination: &Path,
    mut natives: Option<&mut NativeArchiveHandler<'_>>,
    platform: &Platform,
    cancelled: &AtomicBool,
    progress: Option<&Arc<TaskProgress>>,
    offline: Option<&OfflineFiles>,
) -> Result<Vec<PathBuf>> {
    if progress.is_none() && offline.is_none() {
        let mut paths = Vec::new();
        for lib in libraries {
            check_cancelled(cancelled)?;
            if !lib.applies_to(platform)? {
                continue;
            }
            match lib {
                PatchLibrary::Mojang(library) => {
                    if let Some(artifact) = &library.downloads.artifact {
                        let path = destination.join(relative(&artifact.path)?);
                        download(client, &artifact.file, &path, cancelled)?;
                        paths.push(path);
                    }
                    if let Some(classifier) = declared_native_classifier(library, platform) {
                        let classifier = native_classifier_for_library(library, classifier, platform);
                        if let Some(artifact) = library.downloads.classifiers.get(&classifier) {
                            let path = destination.join(relative(&artifact.path)?);
                            download(client, &artifact.file, &path, cancelled)?;
                            if let Some(handle) = natives.as_deref_mut() {
                                handle(&path, &library.extract.exclude)?;
                            }
                        }
                    }
                }
                PatchLibrary::Loader(library) => {
                    let coordinate = MavenCoordinate::parse(&library.name)?;
                    let path = loader_library_path(&coordinate, destination);
                    install_loader_library(client, library, &coordinate, &path, cancelled)?;
                    paths.push(path);
                }
                PatchLibrary::Local { path, .. } => {
                    require_local_library(path, None)?;
                    paths.push(path.clone());
                }
            }
        }
        return Ok(paths);
    }

    let mut paths = Vec::new();
    let mut pending = Vec::new();
    let mut extractions = Vec::new();
    let mut dest_keys = HashSet::new();
    let mut unique_destinations = true;
    for lib in libraries {
        check_cancelled(cancelled)?;
        if !lib.applies_to(platform)? {
            continue;
        }
        match lib {
            PatchLibrary::Mojang(library) => {
                if let Some(artifact) = &library.downloads.artifact {
                    let path = destination.join(relative(&artifact.path)?);
                    unique_destinations &= dest_keys.insert(path.to_string_lossy().to_lowercase());
                    if let Some(queued) = prepare_mojang_transfer(&artifact.file, path.clone(), cancelled)? {
                        pending.push(queued);
                    }
                    paths.push(path);
                }
                if let Some(classifier) = declared_native_classifier(library, platform) {
                    let classifier = native_classifier_for_library(library, classifier, platform);
                    if let Some(artifact) = library.downloads.classifiers.get(&classifier) {
                        let path = destination.join(relative(&artifact.path)?);
                        unique_destinations &=
                            dest_keys.insert(path.to_string_lossy().to_lowercase());
                        if let Some(queued) =
                            prepare_mojang_transfer(&artifact.file, path.clone(), cancelled)?
                        {
                            pending.push(queued);
                        }
                        extractions.push((path, &library.extract.exclude));
                    }
                }
            }
            PatchLibrary::Loader(library) => {
                let coordinate = MavenCoordinate::parse(&library.name)?;
                let path = loader_library_path(&coordinate, destination);
                unique_destinations &= dest_keys.insert(path.to_string_lossy().to_lowercase());
                if let Some(queued) = prepare_loader_transfer(library, path.clone(), cancelled, offline.is_some())? {
                    pending.push(queued);
                }
                paths.push(path);
            }
            PatchLibrary::Local { path, .. } => {
                require_local_library(path, offline)?;
                paths.push(path.clone());
            }
        }
    }
    if let Some(offline) = offline {
        for transfer in &pending {
            offline.check(&transfer.path, false);
        }
        if offline.is_complete()
            && let Some(handle) = natives
        {
            for (path, excludes) in extractions {
                handle(&path, excludes)?;
            }
        }
        return Ok(paths);
    }
    let progress = progress.context("Missing patch library transfer progress")?;
    run_library_transfers_with_progress(
        client,
        &pending,
        http::configured_concurrent_downloads(),
        unique_destinations,
        cancelled,
        progress,
        http::configured_retry_limit(),
    )?;
    if let Some(handle) = natives {
        for (path, excludes) in extractions {
            handle(&path, excludes)?;
        }
    }
    check_cancelled(cancelled)?;
    Ok(paths)
}

fn require_local_library(path: &Path, offline: Option<&OfflineFiles>) -> Result<()> {
    if let Some(offline) = offline {
        offline.check(path, path.is_file());
    } else {
        ensure!(path.is_file(), "Local patch library is missing at {}", path.display());
    }
    Ok(())
}

fn native_classifier_for_arch(classifier: &str, platform: &Platform) -> String {
    let bits = if matches!(
        platform.arch.as_str(),
        "x86" | "i386" | "i686" | "arm" | "arm32" | "armv7l"
    ) {
        "32"
    } else {
        "64"
    };
    classifier.replace("${arch}", bits)
}

#[derive(Clone, Copy)]
struct DeclaredNative<'a> {
    classifier: &'a str,
    exact_arch: bool,
}

fn native_classifier_for_library(library: &Library, declared: DeclaredNative<'_>, platform: &Platform) -> String {
    let classifier = native_classifier_for_arch(declared.classifier, platform);
    if !declared.exact_arch && native_arch(&platform.arch) == "arm64" && !arm64_classifier(&classifier) {
        for architecture in ["arm64", "aarch64"] {
            let explicit = format!("{classifier}-{architecture}");
            if library.downloads.classifiers.contains_key(&explicit) {
                return explicit;
            }
        }
    }
    classifier
}

fn declared_native_classifier<'a>(library: &'a Library, platform: &Platform) -> Option<DeclaredNative<'a>> {
    let arch = native_arch(&platform.arch);
    let aliases: &[&str] = match arch {
        "x64" => &["x64", "x86_64", "amd64"],
        "x86" => &["x86", "i386", "i686"],
        "arm64" => &["arm64", "aarch64"],
        "arm32" => &["arm32", "arm", "armv7l"],
        _ => &[arch],
    };
    let os_aliases: &[&str] = match platform.name {
        "osx" => &["osx", "macos"],
        os => &[os],
    };
    for os in os_aliases {
        for arch in aliases {
            if let Some(classifier) = library.natives.get(&format!("{os}-{arch}")) {
                return Some(DeclaredNative { classifier, exact_arch: true });
            }
        }
    }
    os_aliases.iter().find_map(|os| {
        library.natives.get(*os).map(|classifier| DeclaredNative { classifier, exact_arch: false })
    })
}

fn arm64_classifier(classifier: &str) -> bool {
    matches!(classifier.rsplit('-').next(), Some("arm64" | "aarch64"))
}
enum LibraryIntegrity {
    Sha1 {
        expected: Option<String>,
        sidecar: Option<PathBuf>,
    },
    LiteLoaderMd5 {
        expected_md5: String,
        sidecar: PathBuf,
    },
}

struct QueuedLibraryTransfer {
    url: Url,
    path: PathBuf,
    size: Option<u64>,
    limit: u64,
    integrity: LibraryIntegrity,
}

fn prepare_mojang_transfer(
    file: &Download,
    path: PathBuf,
    cancelled: &AtomicBool,
) -> Result<Option<QueuedLibraryTransfer>> {
    check_cancelled(cancelled)?;
    check_hash(&file.sha1)?;
    if matching_file::<Sha1>(&path, &file.sha1, Some(file.size), file.size, cancelled)? {
        return Ok(None);
    }
    let url = parse_download_url(&file.url)?;
    Ok(Some(QueuedLibraryTransfer {
        url,
        path,
        size: Some(file.size),
        limit: file.size,
        integrity: LibraryIntegrity::Sha1 {
            expected: Some(file.sha1.clone()),
            sidecar: None,
        },
    }))
}

fn prepare_loader_transfer(
    lib: &MavenLibrary,
    path: PathBuf,
    cancelled: &AtomicBool,
    cache_only: bool,
) -> Result<Option<QueuedLibraryTransfer>> {
    check_cancelled(cancelled)?;
    let url = resolve_loader_url(lib, &MavenCoordinate::parse(&lib.name)?)?;
    let limit = lib
        .size
        .unwrap_or(MAVEN_LIBRARY_LIMIT)
        .min(MAVEN_LIBRARY_LIMIT);
    let sidecar = checksum_sidecar(&path);
    let lite_loader = url.host_str() == Some("dl.liteloader.com");
    if lib.sha1.is_none()
        && (cache_only || lib.hint.as_deref() != Some("always-stale"))
        && (!lite_loader || lib.md5.is_none())
        && let Ok(hash) = File::open(&sidecar)
            .map_err(anyhow::Error::from)
            .and_then(read_maven_sha1)
        && matching_file::<Sha1>(&path, &hash, lib.size, limit, cancelled)?
    {
        return Ok(None);
    }
    if lite_loader && lib.sha1.is_none() && (!cache_only || lib.md5.is_some()) {
        let expected_md5 = lib
            .md5
            .as_deref()
            .filter(|h| h.len() == 32 && h.bytes().all(|b| b.is_ascii_hexdigit()))
            .with_context(|| format!("LiteLoader artifact {} has no MD5 checksum", lib.name))?;
        if matching_file::<Md5>(&path, expected_md5, lib.size, limit, cancelled)? {
            return Ok(None);
        }
        return Ok(Some(QueuedLibraryTransfer {
            url,
            path,
            size: lib.size,
            limit,
            integrity: LibraryIntegrity::LiteLoaderMd5 {
                expected_md5: expected_md5.to_owned(),
                sidecar,
            },
        }));
    }
    if let Some(hash) = &lib.sha1 {
        check_hash(hash)?;
        if matching_file::<Sha1>(&path, hash, lib.size, limit, cancelled)? {
            return Ok(None);
        }
    }
    Ok(Some(QueuedLibraryTransfer {
        url,
        path,
        size: lib.size,
        limit,
        integrity: LibraryIntegrity::Sha1 {
            expected: lib.sha1.clone(),
            sidecar: lib.sha1.is_none().then_some(sidecar),
        },
    }))
}

fn execute_library_transfer(
    client: &Client,
    item: &QueuedLibraryTransfer,
    step: &TaskStepHandle,
    cancelled: &AtomicBool,
) -> std::result::Result<(), TransferError> {
    match &item.integrity {
        LibraryIntegrity::LiteLoaderMd5 {
            expected_md5,
            sidecar,
        } => {
            stream_verified_to_file(
                client,
                &item.url,
                Some(ExpectedHash {
                    kind: DigestKind::Md5,
                    hex: expected_md5,
                }),
                item.size,
                item.limit,
                &item.path,
                cancelled,
                Some(step),
                None,
            )?;
            let mut file = File::open(&item.path)
                .map_err(|err| TransferError::from_anyhow(Some(&item.url), err.into()))?;
            let (_, computed_sha1) = copy_digest::<Sha1>(&mut file, &mut io::sink(), item.limit, cancelled)
                .map_err(|err| TransferError::from_anyhow(Some(&item.url), err))?;
            let _ = fs::write(sidecar, &computed_sha1);
            Ok(())
        }
        LibraryIntegrity::Sha1 { expected, sidecar } => {
            let hash = match expected {
                Some(hash) => Cow::Borrowed(hash.as_str()),
                None => Cow::Owned(fetch_maven_sha1_transfer(client, &item.url, cancelled)?),
            };
            let matches = expected.is_none() && matching_file::<Sha1>(
                &item.path, &hash, item.size, item.limit, cancelled,
            ).map_err(|error| TransferError::from_anyhow(Some(&item.url), error))?;
            if !matches {
                stream_verified_to_file(
                    client, &item.url,
                    Some(ExpectedHash { kind: DigestKind::Sha1, hex: &hash }),
                    item.size, item.limit, &item.path, cancelled, Some(step), None,
                )?;
            }
            if let Some(sidecar_path) = sidecar {
                let _ = fs::write(sidecar_path, hash.as_bytes());
            }
            Ok(())
        }
    }
}

fn run_library_transfers_with_progress(
    client: &Client,
    pending: &[QueuedLibraryTransfer],
    workers: usize,
    unique_destinations: bool,
    cancelled: &AtomicBool,
    progress: &Arc<TaskProgress>,
    retry_limit: u32,
) -> Result<()> {
    if pending.is_empty() {
        return Ok(());
    }
    progress.set_status("Downloading required library files...");
    progress.set_details("");
    progress.set_progress(0, None);
    if progress.has_started_steps() {
        progress.set_multi_step(true);
    }
    let mut options = DownloadJobOptions::new("Required library files", true);
    options.max_tries = retry_limit;
    options.workers = if !unique_destinations {
        1
    } else if workers > 0 {
        workers.clamp(1, 50)
    } else {
        http::configured_concurrent_downloads()
    };
    http::run_download_job(
        pending,
        options,
        Some(progress),
        cancelled,
        |item| Some(item.url.clone()),
        |item, step, cancel| execute_library_transfer(client, item, step, cancel),
    )
}

#[cfg(test)]
pub(super) fn select_libraries<'a>(
    mojang: &'a [Library],
    loader: Option<&'a LoaderProfile>,
    forge: Option<&'a PreparedForge>,
    platform: &Platform,
) -> Result<library_order::LibraryOrder<LaunchLibrary<'a>>> {
    select_libraries_with_patches(mojang, loader, forge, &[], platform)
}

pub(super) fn select_libraries_with_patches<'a>(
    mojang: &'a [Library],
    loader: Option<&'a LoaderProfile>,
    forge: Option<&'a PreparedForge>,
    patches: &'a [PatchLibrary],
    platform: &Platform,
) -> Result<library_order::LibraryOrder<LaunchLibrary<'a>>> {
    let mut candidates = Vec::new();
    let add_mojang = |library: &'a Library, candidates: &mut Vec<_>| -> Result<()> {
        if !allowed(library.rules.as_deref(), platform)? {
            return Ok(());
        }
        let kind = if declared_native_classifier(library, platform).is_some() {
            LibraryKind::Native
        } else if library.natives.is_empty()
            && library.downloads.artifact.is_some()
            && native_artifact_matches(&library.name, platform)
        {
            LibraryKind::Regular
        } else {
            return Ok(());
        };
        candidates.push((library.name.as_str(), kind, LaunchLibrary::Mojang(library)));
        Ok(())
    };
    for library in mojang {
        add_mojang(library, &mut candidates)?;
    }
    if let Some(profile) = loader {
        for library in &profile.libraries {
            if allowed(library.rules.as_deref(), platform)? && native_artifact_matches(&library.name, platform) {
                candidates.push((
                    library.name.as_str(),
                    LibraryKind::Regular,
                    LaunchLibrary::Loader(library),
                ));
            }
        }
    }
    if let Some(profile) = forge {
        for (name, path) in &profile.classpath {
            if native_artifact_matches(name, platform) {
                candidates.push((name.as_str(), LibraryKind::Regular, LaunchLibrary::Prepared { name, path }));
            }
        }
    }
    for patch in patches {
        match patch {
            PatchLibrary::Mojang(library) => add_mojang(library, &mut candidates)?,
            PatchLibrary::Loader(library) if patch.applies_to(platform)? => {
                candidates.push((library.name.as_str(), LibraryKind::Regular, LaunchLibrary::Loader(library)));
            }
            PatchLibrary::Local { name, path, .. } if patch.applies_to(platform)? => {
                candidates.push((name.as_str(), LibraryKind::Regular, LaunchLibrary::Local { name, path }));
            }
            _ => {}
        }
    }
    Ok(ordered_libraries(candidates))
}

#[cfg(test)]
pub(super) fn install_libraries(
    client: &Client,
    libraries: library_order::LibraryOrder<LaunchLibrary<'_>>,
    platform: &Platform,
    destination: &Path,
    natives: Option<&Path>,
    cancelled: &AtomicBool,
    workers: usize,
) -> Result<Vec<PathBuf>> {
    let mut extract = |path: &Path, excludes: &[String]| {
        if let Some(directory) = natives {
            extract_natives(path, NativeDestination { directory, java_major: 21 }, excludes, cancelled)?;
        }
        Ok(())
    };
    install_libraries_with_progress(
        client,
        libraries,
        platform,
        destination,
        natives.map(|_| &mut extract as &mut NativeArchiveHandler<'_>),
        cancelled,
        workers,
        None,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn install_libraries_with_progress(
    client: &Client,
    libraries: library_order::LibraryOrder<LaunchLibrary<'_>>,
    platform: &Platform,
    destination: &Path,
    natives: Option<&mut NativeArchiveHandler<'_>>,
    cancelled: &AtomicBool,
    workers: usize,
    progress: Option<&Arc<TaskProgress>>,
    offline: Option<&OfflineFiles>,
) -> Result<Vec<PathBuf>> {
    install_libraries_with_retry_limit(
        client,
        libraries,
        platform,
        destination,
        natives,
        cancelled,
        workers,
        progress,
        http::configured_retry_limit(),
        offline,
    )
}

#[allow(clippy::too_many_arguments)]
fn install_libraries_with_retry_limit(
    client: &Client,
    libraries: library_order::LibraryOrder<LaunchLibrary<'_>>,
    platform: &Platform,
    destination: &Path,
    mut natives: Option<&mut NativeArchiveHandler<'_>>,
    cancelled: &AtomicBool,
    workers: usize,
    progress: Option<&Arc<TaskProgress>>,
    retry_limit: u32,
    offline: Option<&OfflineFiles>,
) -> Result<Vec<PathBuf>> {
    enum Payload<'a> {
        Mojang(&'a Download),
        Loader(&'a MavenLibrary, MavenCoordinate<'a>),
    }

    let mut paths = Vec::with_capacity(libraries.regular.len());
    let mut added_paths = HashSet::new();
    let mut transfers = Vec::new();
    let mut extractions = Vec::new();
    let mut has_lwjgl = false;
    let mut has_lwjgl_native = false;
    let is_lwjgl = |name: &str| {
        name.starts_with("org.lwjgl:lwjgl:")
            || name.starts_with("org.lwjgl.lwjgl:lwjgl:")
            || name.starts_with("org.lwjgl.lwjgl:lwjgl-platform:")
    };
    let is_lwjgl_native = |name: &str| {
        name.starts_with("org.lwjgl:lwjgl-natives-")
            || (is_lwjgl(name) && name.contains(":natives-"))
    };
    for library in libraries.regular {
        check_cancelled(cancelled)?;
        let path = match library {
            LaunchLibrary::Mojang(library) => {
                let lwjgl = is_lwjgl(&library.name);
                has_lwjgl |= lwjgl;
                has_lwjgl_native |= is_lwjgl_native(&library.name);
                let artifact = library
                    .downloads
                    .artifact
                    .as_ref()
                    .context("A classpath library has no artifact")?;
                let path = destination.join(relative(&artifact.path)?);
                transfers.push((path.clone(), Payload::Mojang(&artifact.file)));
                path
            }
            LaunchLibrary::Loader(library) => {
                has_lwjgl |= is_lwjgl(&library.name);
                has_lwjgl_native |= is_lwjgl_native(&library.name);
                let coordinate = MavenCoordinate::parse(&library.name)?;
                let path = loader_library_path(&coordinate, destination);
                transfers.push((path.clone(), Payload::Loader(library, coordinate)));
                path
            }
            LaunchLibrary::Prepared { name, path } | LaunchLibrary::Local { name, path } => {
                if matches!(library, LaunchLibrary::Local { .. }) {
                    require_local_library(path, offline)?;
                }
                has_lwjgl |= is_lwjgl(name);
                has_lwjgl_native |= is_lwjgl_native(name);
                path.to_path_buf()
            }
        };
        if added_paths.insert(path.clone()) {
            paths.push(path);
        }
    }
    let mut companion_transfers = Vec::new();
    for library in libraries.native {
        let LaunchLibrary::Mojang(library) = library else {
            bail!("Unsupported native library source");
        };
        let lwjgl = is_lwjgl(&library.name);
        if let Some(declared) = declared_native_classifier(library, platform) {
            let classifier = native_classifier_for_library(library, declared, platform);
            if lwjgl
                && native_arch(&platform.arch) == "arm64"
                && !declared.exact_arch
                && !arm64_classifier(&classifier)
            {
                bail!(
                    "Minecraft supplies only Intel native libraries for this release. Select an x86-64 Java runtime"
                );
            }
            let LibraryDownload { path, file } = library
                .downloads
                .classifiers
                .get(&classifier)
                .with_context(|| {
                    format!("Minecraft library {} lacks {classifier}", library.name)
                })?;
            let path = destination.join(relative(path)?);
            transfers.push((path.clone(), Payload::Mojang(file)));
            extractions.push((path, &library.extract.exclude));
            has_lwjgl_native |= lwjgl;
            if offline.is_none() && matches!(native_arch(&platform.arch), "x64" | "x86")
                && declared.classifier.contains("${arch}")
            {
                for bits in ["32", "64"] {
                    let companion = declared.classifier.replace("${arch}", bits);
                    if companion != classifier
                        && let Some(download) = library.downloads.classifiers.get(&companion)
                    {
                        let path = destination.join(relative(&download.path)?);
                        companion_transfers.push((path, Payload::Mojang(&download.file)));
                    }
                }
            }
        }
    }
    ensure!(
        !has_lwjgl || has_lwjgl_native,
        "Minecraft has no LWJGL native library for {} on {}",
        platform.arch,
        platform.name
    );

    // Keep companion archives in the cache for a later Java architecture change.
    // They are never extracted and must not replace any selected artifact path.
    if !companion_transfers.is_empty() {
        let mut destinations: HashSet<_> = transfers.iter()
            .map(|(path, _)| path.to_string_lossy().to_lowercase()).collect();
        companion_transfers.retain(|(path, _)| destinations.insert(path.to_string_lossy().to_lowercase()));
        let first_native = transfers.len() - extractions.len();
        transfers.splice(first_native..first_native, companion_transfers);
    }

    // Coordinates can share a destination, including on a case-insensitive
    // filesystem. Keep those profiles in metadata order to avoid racing writes.
    let mut destinations = HashSet::new();
    let unique_destinations = transfers
        .iter()
        .all(|(path, _)| destinations.insert(path.to_string_lossy().to_lowercase()));

    let prepare_payload = |(path, payload): &(PathBuf, Payload<'_>)| match payload {
        Payload::Mojang(file) => prepare_mojang_transfer(file, path.clone(), cancelled),
        Payload::Loader(library, _) => prepare_loader_transfer(library, path.clone(), cancelled, offline.is_some()),
    };

    if let Some(offline) = offline {
        for job in &transfers {
            if let Some(transfer) = prepare_payload(job)? {
                offline.check(&transfer.path, false);
            }
        }
        if offline.is_complete()
            && let Some(handle) = natives
        {
            for (path, excludes) in extractions {
                handle(&path, excludes)?;
            }
        }
        return Ok(paths);
    }

    if let Some(progress) = progress {
        if !unique_destinations && let Some(handle) = natives.as_deref_mut() {
            let regular_count = transfers.len() - extractions.len();
            let mut regular_pending = Vec::new();
            for job in &transfers[..regular_count] {
                if let Some(queued) = prepare_payload(job)? {
                    regular_pending.push(queued);
                }
            }
            run_library_transfers_with_progress(
                client,
                &regular_pending,
                1,
                false,
                cancelled,
                progress,
                retry_limit,
            )?;
            for (job, (path, excludes)) in transfers[regular_count..].iter().zip(extractions) {
                if let Some(queued) = prepare_payload(job)? {
                    run_library_transfers_with_progress(
                        client,
                        &[queued],
                        1,
                        false,
                        cancelled,
                        progress,
                        retry_limit,
                    )?;
                }
                handle(&path, excludes)?;
            }
        } else {
            let mut pending = Vec::new();
            for job in &transfers {
                if let Some(queued) = prepare_payload(job)? {
                    pending.push(queued);
                }
            }
            run_library_transfers_with_progress(
                client,
                &pending,
                workers,
                unique_destinations,
                cancelled,
                progress,
                retry_limit,
            )?;
            if let Some(handle) = natives {
                for (path, excludes) in extractions {
                    handle(&path, excludes)?;
                }
            }
        }
        check_cancelled(cancelled)?;
        return Ok(paths);
    }

    let transfer = |(path, payload): &(PathBuf, Payload<'_>)| match payload {
        Payload::Mojang(file) => download(client, file, path, cancelled),
        Payload::Loader(library, coordinate) => {
            install_loader_library(client, library, coordinate, path, cancelled)
        }
    };
    if !unique_destinations && let Some(handle) = natives.as_deref_mut() {
        // Older profiles can also reuse a native archive path. Extract it
        // immediately after its transfer, before a later entry can replace it.
        let regular_count = transfers.len() - extractions.len();
        for job in &transfers[..regular_count] {
            transfer(job)?;
        }
        for (job, (path, excludes)) in transfers[regular_count..].iter().zip(extractions) {
            transfer(job)?;
            handle(&path, excludes)?;
        }
    } else {
        http::download_batch(
            &transfers,
            if unique_destinations { workers } else { 1 },
            transfer,
            |_| {},
        )?;
        if let Some(handle) = natives {
            for (path, excludes) in extractions {
                handle(&path, excludes)?;
            }
        }
    }
    check_cancelled(cancelled)?;
    Ok(paths)
}

pub(super) fn extract_natives(
    archive: &Path,
    destination: NativeDestination<'_>,
    excludes: &[String],
    cancelled: &AtomicBool,
) -> Result<()> {
    let mut archive = ZipArchive::new(io::BufReader::new(File::open(archive)?))
        .context("Open native library archive")?;
    for i in 0..archive.len() {
        check_cancelled(cancelled)?;
        let mut file = archive.by_index(i)?;
        let name = file.name()?.into_owned();
        if file.is_dir()
            || name.starts_with("META-INF/")
            || excludes.iter().any(|p| name.starts_with(p))
        {
            continue;
        }
        let mut path = destination.directory.join(relative(&name)?);
        if destination.java_major >= 8 && path.extension().is_some_and(|extension| extension == "jnilib") {
            path.set_extension("dylib");
        }
        ensure!(
            file.unix_mode()
                .is_none_or(|mode| mode & 0o170000 != 0o120000),
            "Native library archive contains a symbolic link"
        );
        ensure!(
            file.size() <= NATIVE_FILE_LIMIT,
            "Native library archive entry {} is too large",
            name
        );
        fs::create_dir_all(path.parent().context("Native library path has no parent")?)?;
        // Enforce the cap during decompression and allow cancellation inside a large entry.
        let mut writer = io::BufWriter::new(File::create(path)?);
        let mut written = 0u64;
        let mut buffer = [0u8; 64 * 1024];
        loop {
            check_cancelled(cancelled)?;
            let count = file.read(&mut buffer)?;
            if count == 0 {
                break;
            }
            written += count as u64;
            ensure!(written <= NATIVE_FILE_LIMIT, "Native library archive entry {name} is too large");
            writer.write_all(&buffer[..count])?;
        }
        writer.flush()?;
    }
    Ok(())
}

fn asset_source_label(resource_base: &str) -> String {
    if resource_base.trim_end_matches('/') == DEFAULT_RESOURCE_BASE.trim_end_matches('/') {
        "Mojang".to_owned()
    } else {
        Url::parse(resource_base)
            .ok()
            .and_then(|u| u.host_str().map(str::to_owned))
            .filter(|h| !h.is_empty())
            .unwrap_or_else(|| "Mojang".to_owned())
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn install_assets_with_progress(
    client: &Client,
    source: &AssetIndexDownload,
    assets: &Path,
    cancelled: &AtomicBool,
    workers: usize,
    progress: impl FnMut(usize, usize),
    task_progress: Option<&Arc<TaskProgress>>,
) -> Result<AssetIndex> {
    let servers = http::download_servers();
    install_assets_with_resource_base_and_progress(
        client,
        source,
        assets,
        cancelled,
        workers,
        progress,
        task_progress,
        servers.assets.as_ref().map_or(DEFAULT_RESOURCE_BASE, Url::as_str),
        http::configured_retry_limit(),
    )
}

// OneSix profiles predating assetIndex supplied only the index ID. The
// legacy index URL embeds its SHA-1 but the old format has no byte count.
pub(super) fn legacy_asset_descriptor(id: &str) -> Result<AssetIndexDownload> {
    ensure!(id == "legacy", "No verified asset index is available for {id}");
    let sha1 = "c0fd82e8ce9fbc93119e40d96d5a4e62cfa3f729";
    Ok(AssetIndexDownload {
        id: id.to_owned(),
        file: Download {
            sha1: sha1.to_owned(),
            size: 0,
            url: format!("https://piston-meta.mojang.com/mc/assets/legacy/{sha1}/legacy.json"),
        },
    })
}

pub(super) fn read_cached_assets(
    source: &AssetIndexDownload, assets: &Path, offline: &OfflineFiles, cancelled: &AtomicBool,
) -> Result<Option<AssetIndex>> {
    let id = segment(&source.id)?;
    let index_path = assets.join("indexes").join(format!("{id}.json"));
    let valid = if source.file.size == 0 {
        has_verified_sha1(&index_path, &source.file.sha1, None, METADATA_LIMIT, cancelled)?
    } else {
        has_verified_download(&index_path, &source.file, cancelled)?
    };
    if !offline.check(&index_path, valid) {
        return Ok(None);
    }
    let index: AssetIndex = read_json_file(&index_path, METADATA_LIMIT).context("Read cached Minecraft asset index")?;
    let objects = assets.join("objects");
    let mut checked = HashSet::new();
    for object in index.objects.values() {
        check_cancelled(cancelled)?;
        if checked.insert((&object.hash, object.size)) {
            check_hash(&object.hash)?;
            let path = objects.join(&object.hash[..2]).join(&object.hash);
            offline.check(&path, has_verified_sha1(&path, &object.hash, Some(object.size), object.size, cancelled)?);
        }
    }
    Ok(Some(index))
}

#[allow(clippy::too_many_arguments)]
fn install_assets_with_resource_base_and_progress(
    client: &Client,
    source: &AssetIndexDownload,
    assets: &Path,
    cancelled: &AtomicBool,
    workers: usize,
    mut progress: impl FnMut(usize, usize),
    task_progress: Option<&Arc<TaskProgress>>,
    resource_base: &str,
    retry_limit: u32,
) -> Result<AssetIndex> {
    let id = segment(&source.id)?;
    let index_path = assets.join("indexes").join(format!("{id}.json"));
    if let Some(p) = task_progress {
        p.set_status("Updating assets index...");
        p.set_details("");
        p.set_progress(0, None);
    }
    if source.file.size == 0 {
        verified_download(client, &source.file.url, &source.file.sha1, None, METADATA_LIMIT, &index_path, cancelled)
            .context("Download legacy Minecraft asset index")?;
    } else {
        download_with_retry_limit(
            client,
            &source.file,
            &index_path,
            cancelled,
            task_progress,
            "Asset index",
            retry_limit,
        )
        .context("Download Minecraft asset index")?;
    }
    let index: AssetIndex =
        read_json_file(&index_path, METADATA_LIMIT).context("Read Minecraft asset index")?;
    let objects = assets.join("objects");
    let mut hashes = HashSet::new();
    let mut unique: Vec<_> = index
        .objects
        .values()
        .filter(|object| hashes.insert(&object.hash))
        .collect();
    unique.sort_unstable_by_key(|object| std::cmp::Reverse(object.size));
    let base = download_servers::normalize(resource_base).context("Invalid Minecraft asset server")?;
    let use_mirror = base.as_str() != DEFAULT_RESOURCE_BASE;
    if task_progress.is_some() || use_mirror {
        let mut pending = Vec::new();
        for object in &unique {
            check_cancelled(cancelled)?;
            check_hash(&object.hash)?;
            let prefix = &object.hash[..2];
            let path = objects.join(prefix).join(&object.hash);
            if has_size(&path, object.size) {
                continue;
            }
            let url = base.join(&format!("{prefix}/{}", object.hash))?;
            pending.push((url, path, &object.hash, object.size));
        }
        let cached_count = unique.len() - pending.len();
        if !pending.is_empty() {
            if let Some(p) = task_progress {
                p.set_status(format!("Getting the asset files from {}...", asset_source_label(resource_base)));
                p.set_details("");
                p.set_progress(0, None);
                if p.has_started_steps() {
                    p.set_multi_step(true);
                }
            }
            let mirror = use_mirror.then_some(&base);
            let mirror_client = mirror.map(|base| {
                let base = base.clone();
                download_servers::client(minecraft_download_builder()?, move |url| download_servers::serves(&base, url))
            }).transpose()?;
            let client = mirror_client.as_ref().unwrap_or(client);
            let mut options = DownloadJobOptions::new("Game assets", true);
            options.max_tries = retry_limit;
            options.workers = if workers > 0 {
                workers.clamp(1, 50)
            } else {
                http::configured_concurrent_downloads()
            };
            let (tx, rx) = std::sync::mpsc::channel();
            let pending_ref = &pending;
            let total_unique = unique.len();
            if cached_count > 0 {
                progress(cached_count, total_unique);
            }
            let job_result = std::thread::scope(|scope| {
                let job = scope.spawn(move || {
                    let result = http::run_download_job(
                        pending_ref,
                        options,
                        task_progress,
                        cancelled,
                        |(url, _, _, _)| Some(url.clone()),
                        |(url, path, hash, size), step, cancel| {
                            stream_verified_to_file(
                                client,
                                url,
                                Some(ExpectedHash {
                                    kind: DigestKind::Sha1,
                                    hex: hash,
                                }),
                                Some(*size),
                                *size,
                                path,
                                cancel,
                                Some(step),
                                mirror,
                            )?;
                            let _ = tx.send(());
                            Ok(())
                        },
                    );
                    drop(tx);
                    result
                });
                for (index, ()) in rx.into_iter().enumerate() {
                    progress(cached_count + index + 1, total_unique);
                }
                job.join()
                    .map_err(|_| anyhow::anyhow!("Asset download worker panicked"))?
            });
            job_result?;
        } else {
            progress(unique.len(), unique.len());
        }
    } else {
        http::download_batch(
            &unique,
            workers,
            |object| install_asset_object(client, &objects, object, cancelled),
            |completed| progress(completed, unique.len()),
        )?;
    }
    check_cancelled(cancelled)?;
    Ok(index)
}

pub(super) fn reconstruct_legacy_assets(
    index: AssetIndex,
    id: &str,
    assets: &Path,
    game_dir: &Path,
    cancelled: &AtomicBool,
    diagnostic: impl Fn(&str) -> Result<()>,
) -> Result<Option<PathBuf>> {
    let id = segment(id)?;
    let target = if index.virtual_assets {
        Some(assets.join("virtual").join(id))
    } else if index.map_to_resources {
        Some(game_dir.join("resources"))
    } else {
        None
    };
    if let Some(root) = &target {
        let objects = assets.join("objects");
        let mut first_error = None;
        for (name, object) in &index.objects {
            check_cancelled(cancelled)?;
            check_hash(&object.hash)?;
            let path = root.join(relative(name)?);
            if !path.exists() {
                let source = objects.join(&object.hash[..2]).join(&object.hash);
                if let Err(error) = copy_asset_if_missing(&source, &path)
                    && first_error.is_none()
                {
                    first_error = Some(format!("Failed to reconstruct Minecraft assets at {}. {error:#}", path.display()));
                }
            }
        }
        if let Some(error) = first_error {
            diagnostic(&error)?;
        }
    }
    check_cancelled(cancelled)?;
    Ok(target)
}

/// Whether `path` is a regular file of exactly `size` bytes.
pub(super) fn has_size(path: &Path, size: u64) -> bool {
    fs::metadata(path).is_ok_and(|info| info.is_file() && info.len() == size)
}

pub(super) fn install_asset_object(
    client: &Client,
    objects: &Path,
    object: &AssetObject,
    cancelled: &AtomicBool,
) -> Result<()> {
    check_cancelled(cancelled)?;
    check_hash(&object.hash)?;
    let prefix = &object.hash[..2];
    let path = objects.join(prefix).join(&object.hash);
    // Objects are content-addressed and only ever stored by renaming a fully
    // verified temporary file, so a file of the right size is the right file.
    // Hashing every asset again on every launch was the bulk of the launch time.
    if has_size(&path, object.size) {
        return Ok(());
    }
    let url = format!(
        "https://resources.download.minecraft.net/{prefix}/{}",
        object.hash
    );
    fetch_and_publish(
        client,
        &url,
        &object.hash,
        Some(object.size),
        object.size,
        &path,
        cancelled,
    )
}

fn copy_asset_if_missing(source: &Path, path: &Path) -> Result<()> {
    let parent = path.parent().context("Asset path has no parent")?;
    fs::create_dir_all(parent)?;
    let mut file = NamedTempFile::new_in(parent)?;
    io::copy(&mut File::open(source)?, &mut file)?;
    match file.persist_noclobber(path) {
        Ok(_) => {}
        Err(err) if err.error.kind() == io::ErrorKind::AlreadyExists => {}
        Err(err) => return Err(err.into()),
    }
    Ok(())
}

pub(super) fn install_log_configuration_with_progress(
    client: &Client,
    logging: Option<&Logging>,
    assets: &Path,
    cancelled: &AtomicBool,
    progress: Option<&Arc<TaskProgress>>,
    offline: Option<&OfflineFiles>,
) -> Result<Option<String>> {
    let Some(logging) = logging else {
        return Ok(None);
    };
    let path = assets
        .join("log_configs")
        .join(segment(&logging.client.file.id)?);
    if let Some(offline) = offline {
        offline.check(&path, has_verified_download(&path, &logging.client.file.download, cancelled)?);
    } else {
        download_with_progress(client, &logging.client.file.download, &path, cancelled, progress, "Logging configuration")
            .context("Install Minecraft logging configuration")?;
    }
    let path = path.to_string_lossy();
    Ok(Some(super::launch::expand_values(
        &logging.client.argument,
        &BTreeMap::from([("path", path.as_ref())]),
    )?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn minecraft_archive_download_stays_within_the_same_collection_file() -> Result<()> {
        let snapshot = "assets.minecraft.net-2013-11-13/assets.minecraft.net/13w12_/minecraft.jar";
        let source = Url::parse(&format!("https://archive.org/download/{snapshot}"))?;
        let mirror = Url::parse(&format!("https://dn721705.ca.archive.org/0/items/{snapshot}"))?;
        assert!(trusted_download(&source));
        assert!(!trusted_download(&mirror));
        assert!(archive_snapshot_redirect(&source, &mirror));
        for url in [
            "https://archive.org/download/other-collection/example.jar".to_owned(),
            "https://dn721705.ca.archive.org/0/items/other-collection/example.jar".to_owned(),
            format!("https://archive.org.example/0/items/{snapshot}"),
        ] {
            let untrusted = Url::parse(&url)?;
            assert!(!trusted_download(&untrusted));
            assert!(!archive_snapshot_redirect(&source, &untrusted));
        }
        Ok(())
    }

    #[test]
    fn modern_and_legacy_native_classifiers_match_os_and_jvm_architecture() -> Result<()> {
        let platform = |name, arch: &str| Platform { name, arch: arch.into(), version: String::new() };
        let arm_mac = platform("osx", "aarch64");
        assert!(native_artifact_matches("org.lwjgl:lwjgl:3:natives-macos-arm64", &arm_mac));
        assert!(!native_artifact_matches("org.lwjgl:lwjgl:3:natives-macos", &arm_mac));
        assert!(!native_artifact_matches("org.lwjgl:lwjgl:3:natives-linux-arm64", &arm_mac));
        let x64_win = platform("windows", "amd64");
        assert!(native_artifact_matches("org.lwjgl:lwjgl:3:natives-windows", &x64_win));
        assert!(!native_artifact_matches("org.lwjgl:lwjgl:3:natives-windows-x86", &x64_win));
        let x86_win = platform("windows", "x86");
        assert!(native_artifact_matches("org.lwjgl:lwjgl:3:natives-windows-x86", &x86_win));
        assert_eq!(native_classifier_for_arch("natives-windows-${arch}", &x86_win), "natives-windows-32");
        assert_eq!(native_classifier_for_arch("natives-windows-${arch}", &x64_win), "natives-windows-64");
        let library: Library = serde_json::from_value(serde_json::json!({
            "name": "org.lwjgl.lwjgl:lwjgl-platform:2",
            "natives": {"osx":"natives-osx"},
            "downloads": {"classifiers": {"natives-osx-arm64": {"path":"arm.jar","sha1":"","size":1,"url":"https://resources.example/arm.jar"}}}
        }))?;
        let declared = declared_native_classifier(&library, &arm_mac).unwrap();
        assert!(!declared.exact_arch);
        assert_eq!(native_classifier_for_library(&library, declared, &arm_mac), "natives-osx-arm64");
        let explicit: Library = serde_json::from_value(serde_json::json!({
            "name": "org.lwjgl.lwjgl:lwjgl-platform:2",
            "natives": {"macos-aarch64": "vendor-classifier", "osx":"natives-osx"},
            "downloads": {}
        }))?;
        let declared = declared_native_classifier(&explicit, &arm_mac).unwrap();
        assert!(declared.exact_arch);
        assert_eq!(native_classifier_for_library(&explicit, declared, &arm_mac), "vendor-classifier");
        Ok(())
    }

    #[test]
    fn loader_artifact_hints_keep_extension_and_trust_checks() -> Result<()> {
        let cache = tempfile::tempdir()?;
        let path = cache.path().join("bundle.zip");
        fs::write(&path, b"cached")?;
        fs::write(checksum_sidecar(&path), format!("{:x}", Sha1::digest(b"cached")))?;
        let cancelled = AtomicBool::new(false);
        let mut library: MavenLibrary = serde_json::from_value(serde_json::json!({
            "name": "org.fixture:bundle:1@zip",
            "MMC-absoluteUrl": "https://files.prismlauncher.org/maven/custom-bundle.zip",
            "MMC-hint": "always-stale"
        }))?;
        let coordinate = MavenCoordinate::parse(&library.name)?;
        assert_eq!(coordinate.file_name(), "bundle-1.zip");
        assert!(MavenCoordinate::parse("org.fixture:bundle:1@../zip").is_err());
        assert_eq!(resolve_loader_url(&library, &coordinate)?.path(), "/maven/custom-bundle.zip");
        assert!(prepare_loader_transfer(&library, path.clone(), &cancelled, true)?.is_none());
        assert!(prepare_loader_transfer(&library, path, &cancelled, false)?.is_some());
        drop(coordinate);
        library.absolute_url = Some("https://files.prismlauncher.org/untrusted/custom-bundle.zip".into());
        assert!(resolve_loader_url(&library, &MavenCoordinate::parse(&library.name)?).is_err());
        Ok(())
    }

    #[test]
    fn bsd_launch_requires_matching_natives_even_with_loader_and_local_overrides() -> Result<()> {
        let platform = Platform { name: "freebsd", arch: "amd64".into(), version: String::new() };
        let root = tempfile::tempdir()?;
        let client = download_client()?;
        let cancelled = AtomicBool::new(false);
        let profile: LoaderProfile = serde_json::from_value(serde_json::json!({
            "inheritsFrom":"fixture", "mainClass":"fixture.Game", "libraries":[
                {"name":"org.lwjgl:lwjgl:3:natives-linux"}
            ]
        }))?;
        let patches = parse_patch_libraries(&[
            serde_json::json!({"name":"org.lwjgl:lwjgl:3", "MMC-hint":"local", "MMC-filename":"core.jar"}),
            serde_json::json!({"name":"org.lwjgl:lwjgl:3:natives-openbsd", "MMC-hint":"local", "MMC-filename":"openbsd.jar"}),
            serde_json::json!({"name":"org.lwjgl:lwjgl:3:natives-windows"}),
            serde_json::json!({"name":"org.lwjgl:lwjgl:3:natives-freebsd", "MMC-hint":"local", "MMC-filename":"freebsd.jar"}),
        ], root.path())?;
        let core = root.path().join("core.jar");
        let native = root.path().join("freebsd.jar");
        fs::write(&core, b"fixture")?;
        fs::write(&native, b"fixture")?;
        let prepare = |entries| {
            let selected = select_libraries_with_patches(&[], Some(&profile), None, entries, &platform)?;
            install_libraries(&client, selected, &platform, root.path(), None, &cancelled, 1)
        };
        let error = prepare(&patches[..3]).expect_err("Foreign natives must not satisfy the LWJGL check");
        assert!(error.to_string().contains("no LWJGL native library"), "{error:#}");
        assert_eq!(prepare(&patches)?, [core, native]);
        Ok(())
    }

    #[test]
    fn bsd_launch_selects_only_matching_lwjgl_natives() -> Result<()> {
        let mut profile = Vec::<Library>::new();
        for os in ["linux", "freebsd", "openbsd"] {
            profile.push(serde_json::from_value(serde_json::json!({
                "name": format!("org.lwjgl:lwjgl:3:natives-{os}"),
                "rules": [{"action":"allow", "os":{"name":os}}],
                "downloads":{"artifact":{
                    "path":format!("{os}.jar"), "url":format!("https://example.org/{os}.jar"),
                    "sha1":"", "size":1
                }}
            }))?);
        }
        let legacy: Library = serde_json::from_value(serde_json::json!({
            "name":"org.lwjgl.lwjgl:lwjgl-platform:2",
            "natives":{"linux":"linux-only", "freebsd-x86_64":"freebsd-native", "openbsd":"openbsd-native"},
            "downloads":{}
        }))?;
        for os in ["freebsd", "openbsd"] {
            let platform = Platform {
                name: super::super::launch::platform_name(os)?,
                arch: "amd64".into(),
                version: String::new(),
            };
            let selected = select_libraries(&profile, None, None, &platform)?;
            let [LaunchLibrary::Mojang(active)] = selected.regular.as_slice() else {
                bail!("Expected one {os} native artifact");
            };
            assert_eq!(active.name, format!("org.lwjgl:lwjgl:3:natives-{os}"));
            assert!(!native_artifact_matches("org.lwjgl:lwjgl:3:natives-linux", &platform));
            let declared = declared_native_classifier(&legacy, &platform).unwrap();
            assert_eq!(declared.classifier, format!("{os}-native"));
        }
        Ok(())
    }

    #[test]
    fn legacy_native_companion_is_cached_without_extracting_it() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let libraries = directory.path().join("libraries");
        let natives = directory.path().join("natives");
        fs::create_dir_all(&libraries)?;
        fs::create_dir_all(&natives)?;
        let archive = |filename: &str| -> Result<Vec<u8>> {
            let mut zip = zip::ZipWriter::new(io::Cursor::new(Vec::new()));
            zip.start_file(filename, zip::write::SimpleFileOptions::default())?;
            zip.write_all(filename.as_bytes())?;
            Ok(zip.finish()?.into_inner())
        };
        let active = archive("active.dll")?;
        let companion = archive("companion.dll")?;
        fs::write(libraries.join("native64.jar"), &active)?;
        let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
        listener.set_nonblocking(true)?;
        let base = format!("http://{}", listener.local_addr()?);
        let artifact = |name: &str, body: &[u8]| serde_json::json!({
            "path": name, "url": format!("{base}/{name}"),
            "size": body.len(), "sha1": format!("{:x}", Sha1::digest(body)),
        });
        let profile: Vec<Library> = serde_json::from_value(serde_json::json!([{
            "name": "org.fixture:platform:1",
            "natives": {"windows":"natives-windows-${arch}"},
            "downloads": {"classifiers": {
                "natives-windows-32": artifact("native32.jar", &companion),
                "natives-windows-64": artifact("native64.jar", &active),
            }}
        }]))?;
        let server = std::thread::spawn(move || -> Result<()> {
            use std::io::{BufRead as _, BufReader};
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            loop {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        // Windows may inherit the listener's nonblocking mode on accept.
                        stream.set_nonblocking(false)?;
                        stream.set_read_timeout(Some(Duration::from_secs(2)))?;
                        let mut request = String::new();
                        BufReader::new(&mut stream).read_line(&mut request)?;
                        ensure!(request.starts_with("GET /native32.jar "), "Expected the 32-bit companion");
                        write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", companion.len())?;
                        stream.write_all(&companion)?;
                        return Ok(());
                    }
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock
                        && std::time::Instant::now() < deadline => std::thread::sleep(Duration::from_millis(10)),
                    Err(error) => return Err(error.into()),
                }
            }
        });
        let platform = Platform { name: "windows", arch: "amd64".into(), version: String::new() };
        let client = crate::system::http::direct_test_client(Duration::from_secs(2));
        let cancel = AtomicBool::new(false);
        let selected = select_libraries(&profile, None, None, &platform)?;
        let result = install_libraries(&client, selected, &platform, &libraries, Some(&natives), &cancel, 2);
        server.join().expect("companion fixture server panicked")?;
        assert!(result?.is_empty());
        assert!(libraries.join("native32.jar").is_file());
        assert!(natives.join("active.dll").is_file());
        assert!(!natives.join("companion.dll").exists());

        fs::remove_file(libraries.join("native32.jar"))?;
        let offline = OfflineFiles::default();
        let selected = select_libraries(&profile, None, None, &platform)?;
        install_libraries_with_progress(&client, selected, &platform, &libraries, None, &cancel, 2, None, Some(&offline))?;
        assert!(offline.is_complete());
        Ok(())
    }

    #[test]
    fn native_extraction_converts_jnilib_only_for_java_eight_and_newer() -> Result<()> {
        let fixture = tempfile::tempdir()?;
        let bundle = fixture.path().join("fixture.zip");
        let mut zip = zip::ZipWriter::new(File::create(&bundle)?);
        for name in ["lib/lwjgl.jnilib", "lib/unchanged.dll", "excluded/extra.jnilib", "META-INF/manifest"] {
            zip.start_file(name, zip::write::SimpleFileOptions::default())?;
            zip.write_all(name.as_bytes())?;
        }
        zip.finish()?;
        for java_major in [7, 8, 21] {
            let directory = fixture.path().join(java_major.to_string());
            let destination = NativeDestination { directory: &directory, java_major };
            extract_natives(&bundle, destination, &["excluded/".into()], &AtomicBool::new(false))?;
            assert_eq!(directory.join("lib/lwjgl.jnilib").is_file(), java_major < 8);
            assert_eq!(directory.join("lib/lwjgl.dylib").is_file(), java_major >= 8);
            assert!(directory.join("lib/unchanged.dll").is_file());
            assert!(!directory.join("META-INF").exists());
            assert!(!directory.join("excluded").exists());
        }
        Ok(())
    }

    #[test]
    fn loader_library_respects_the_current_metadata_checksum() -> Result<()> {
        let cache = tempfile::tempdir()?;
        let cached = cache.path().join("org/fixture/library/1/library-1.jar");
        fs::create_dir_all(cached.parent().context("fixture parent")?)?;
        fs::write(&cached, b"old")?;
        fs::write(checksum_sidecar(&cached), format!("{:x}", Sha1::digest(b"old")))?;

        let client = crate::system::http::direct_test_client(Duration::from_secs(1));
        let cancelled = AtomicBool::new(false);
        for (host, sha1, md5) in [
            ("maven.fabricmc.net", Some(format!("{:x}", Sha1::digest(b"new"))), None),
            ("dl.liteloader.com", None, Some(format!("{:x}", Md5::digest(b"new")))),
        ] {
            let library = MavenLibrary {
                name: "org.fixture:library:1".into(),
                // The insecure scheme is rejected before any network request.
                url: format!("http://{host}/"),
                absolute_url: None,
                hint: None,
                sha1,
                size: Some(3),
                md5,
                rules: None,
            };
            let coordinate = MavenCoordinate::parse(&library.name)?;
            let result =
                install_loader_library(&client, &library, &coordinate, &cached, &cancelled);
            let error = result.expect_err("the previous checksum cannot validate the new release");
            assert!(format!("{error:#}").contains("Unrecognized Minecraft download URL"));
            assert_eq!(fs::read(&cached)?, b"old");
        }
        Ok(())
    }

    #[test]
    fn install_libraries_with_progress_uses_single_retry_layer_and_reports_steps() -> Result<()> {
        use std::io::{BufRead, BufReader, Write};
        use std::net::TcpListener;
        use std::sync::Arc;
        use std::sync::atomic::AtomicUsize;

        use crate::minecraft::models::{Extract, LibraryDownloads};
        use crate::system::progress::{RetryDecision, TaskProgress, TaskStepState};

        let cached_bytes = b"already-cached-lib";
        let ok_bytes = b"downloaded-ok-lib";
        let lib_a_bytes = b"library-alpha-bytes";
        let lib_b_bytes = b"library-beta-bytes";
        let sha1_hex = |data: &[u8]| format!("{:x}", Sha1::digest(data));

        let dir = tempfile::tempdir()?;
        let dest = dir.path().join("libraries");
        fs::create_dir_all(dest.join("org/test/cached/1.0"))?;
        fs::write(
            dest.join("org/test/cached/1.0/cached-1.0.jar"),
            cached_bytes,
        )?;

        let listener = TcpListener::bind("127.0.0.1:0")?;
        let addr = listener.local_addr()?;
        let cached_hits = Arc::new(AtomicUsize::new(0));
        let ok_hits = Arc::new(AtomicUsize::new(0));
        let flaky_hits = Arc::new(AtomicUsize::new(0));
        let alpha_hits = Arc::new(AtomicUsize::new(0));
        let beta_hits = Arc::new(AtomicUsize::new(0));

        let cached_hits_s = Arc::clone(&cached_hits);
        let ok_hits_s = Arc::clone(&ok_hits);
        let flaky_hits_s = Arc::clone(&flaky_hits);
        let alpha_hits_s = Arc::clone(&alpha_hits);
        let beta_hits_s = Arc::clone(&beta_hits);

        // Expect: 1 hit for ok.jar + 3 hits for flaky.jar (retry_limit = 2 => 1 + 2 = 3, NOT 3*3=9)
        // + 1 hit for alpha.jar + 1 hit for beta.jar = 6 total requests.
        let server = thread::spawn(move || {
            for _ in 0..6 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(&mut stream);
                let mut req_line = String::new();
                reader.read_line(&mut req_line).unwrap();
                let mut line = String::new();
                while reader.read_line(&mut line).unwrap() > 0 {
                    if line == "\r\n" || line == "\n" {
                        break;
                    }
                    line.clear();
                }
                let send_bytes = |s: &mut std::net::TcpStream, status: &str, body: &[u8]| {
                    let hdr = format!(
                        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    s.write_all(hdr.as_bytes()).unwrap();
                    s.write_all(body).unwrap();
                };
                if req_line.contains("/cached.jar") {
                    cached_hits_s.fetch_add(1, Ordering::Relaxed);
                    send_bytes(&mut stream, "200 OK", cached_bytes);
                } else if req_line.contains("/ok.jar") {
                    ok_hits_s.fetch_add(1, Ordering::Relaxed);
                    send_bytes(&mut stream, "200 OK", ok_bytes);
                } else if req_line.contains("/flaky.jar") {
                    flaky_hits_s.fetch_add(1, Ordering::Relaxed);
                    send_bytes(&mut stream, "500 Internal Server Error", b"");
                } else if req_line.contains("/alpha.jar") {
                    alpha_hits_s.fetch_add(1, Ordering::Relaxed);
                    send_bytes(&mut stream, "200 OK", lib_a_bytes);
                } else if req_line.contains("/beta.jar") {
                    beta_hits_s.fetch_add(1, Ordering::Relaxed);
                    send_bytes(&mut stream, "200 OK", lib_b_bytes);
                } else {
                    send_bytes(&mut stream, "404 Not Found", b"");
                }
            }
        });

        let make_lib = |coord: &str, path: &str, url_path: &str, bytes: &[u8]| Library {
            name: coord.to_owned(),
            downloads: LibraryDownloads {
                artifact: Some(LibraryDownload {
                    path: path.to_owned(),
                    file: Download {
                        sha1: sha1_hex(bytes),
                        size: bytes.len() as u64,
                        url: format!("http://{addr}/{url_path}"),
                    },
                }),
                classifiers: BTreeMap::new(),
            },
            rules: None,
            natives: BTreeMap::new(),
            extract: Extract::default(),
        };

        let platform = Platform {
            name: "windows",
            arch: "x86_64".to_owned(),
            version: String::new(),
        };
        let client = crate::system::http::direct_test_client(Duration::from_secs(5));

        // Part A: 1 cached + 1 ok + 1 permanently failing (500) with retry_limit = 2.
        // Must make exactly 1 + 2 = 3 HTTP requests for flaky.jar (not 3*3=9) and prompt RetryDecision::Abort.
        let lib_cached = make_lib(
            "org.test:cached:1.0",
            "org/test/cached/1.0/cached-1.0.jar",
            "cached.jar",
            cached_bytes,
        );
        let lib_cached_b = make_lib(
            "org.test:cached:1.0",
            "org/test/cached/1.0/cached-1.0.jar",
            "cached.jar",
            cached_bytes,
        );
        let lib_ok = make_lib(
            "org.test:ok:1.0",
            "org/test/ok/1.0/ok-1.0.jar",
            "ok.jar",
            ok_bytes,
        );
        let lib_flaky = make_lib(
            "org.test:flaky:1.0",
            "org/test/flaky/1.0/flaky-1.0.jar",
            "flaky.jar",
            b"expected-flaky-bytes",
        );
        let libs_a = vec![lib_cached, lib_ok, lib_flaky];
        let selected_a = select_libraries(&libs_a, None, None, &platform)?;

        let progress_a = TaskProgress::noop();
        let p_ui = Arc::clone(&progress_a);
        let ui_thread = thread::spawn(move || {
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            loop {
                if let Some(prompt) = p_ui.snapshot().retry_prompt {
                    assert_eq!(prompt.attempt, 3);
                    assert_eq!(prompt.total_requests, 2);
                    assert_eq!(prompt.failed_requests.len(), 1);
                    p_ui.resolve_retry(RetryDecision::Abort);
                    break;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "timed out waiting for NetworkJobFailedDialog retry prompt"
                );
                thread::sleep(Duration::from_millis(5));
            }
        });

        let err = install_libraries_with_retry_limit(
            &client,
            selected_a,
            &platform,
            &dest,
            None,
            progress_a.cancelled_flag(),
            2,
            Some(&progress_a),
            2,
            None,
        )
        .unwrap_err();
        ui_thread.join().unwrap();
        assert!(err.to_string().contains("500") || err.to_string().contains("failed"));
        assert_eq!(cached_hits.load(Ordering::Relaxed), 0);
        assert_eq!(ok_hits.load(Ordering::Relaxed), 1);
        assert_eq!(
            flaky_hits.load(Ordering::Relaxed),
            3,
            "run_download_job with retry_limit=2 must perform 3 total attempts, not nested 3*3=9"
        );
        assert_eq!(
            fs::read(dest.join("org/test/ok/1.0/ok-1.0.jar"))?,
            ok_bytes
        );

        // Part B: multi-step happy path via install_libraries_with_progress (1 cached skipped + 2 fetched).
        let lib_alpha = make_lib(
            "org.test:alpha:1.0",
            "org/test/alpha/1.0/alpha-1.0.jar",
            "alpha.jar",
            lib_a_bytes,
        );
        let lib_beta = make_lib(
            "org.test:beta:1.0",
            "org/test/beta/1.0/beta-1.0.jar",
            "beta.jar",
            lib_b_bytes,
        );
        let libs_b = vec![lib_cached_b, lib_alpha, lib_beta];
        let selected_b = select_libraries(&libs_b, None, None, &platform)?;
        let progress_b = TaskProgress::noop();
        let installed_paths = install_libraries_with_progress(
            &client,
            selected_b,
            &platform,
            &dest,
            None,
            progress_b.cancelled_flag(),
            2,
            Some(&progress_b),
            None,
        )?;
        server.join().unwrap();

        assert_eq!(installed_paths.len(), 3);
        assert_eq!(alpha_hits.load(Ordering::Relaxed), 1);
        assert_eq!(beta_hits.load(Ordering::Relaxed), 1);
        assert_eq!(cached_hits.load(Ordering::Relaxed), 0);
        assert_eq!(
            fs::read(dest.join("org/test/alpha/1.0/alpha-1.0.jar"))?,
            lib_a_bytes
        );
        assert_eq!(
            fs::read(dest.join("org/test/beta/1.0/beta-1.0.jar"))?,
            lib_b_bytes
        );

        let snap_b = progress_b.snapshot();
        assert!(snap_b.is_multi_step);
        assert_eq!(snap_b.status, "Downloading required library files...");
        assert_eq!(snap_b.details, "2 out of 2 complete");
        assert_eq!(snap_b.current, 2);
        assert_eq!(snap_b.total, Some(2));
        assert_eq!(snap_b.steps.len(), 3);
        let group = &snap_b.steps[0];
        assert_eq!(group.status, "Required library files");
        assert!(snap_b.steps[1..].iter().all(|s| s.parent_uid == Some(group.uid)));
        assert!(
            snap_b
                .steps
                .iter()
                .all(|s| s.state == TaskStepState::Succeeded)
        );
        Ok(())
    }

    #[test]
    fn reconstructs_legacy_assets_at_the_upstream_destination_without_replacing_existing_files() -> Result<()> {
        for (virtual_assets, map_to_resources) in [(true, true), (true, false), (false, true)] {
            let root = tempfile::tempdir()?;
            let assets = root.path().join("assets");
            let game_dir = root.path().join("game");
            let virtual_root = assets.join("virtual/legacy");
            let resources = game_dir.join("resources");
            let expected = if virtual_assets { &virtual_root } else { &resources };
            let other = if virtual_assets { &resources } else { &virtual_root };

            let bytes = b"original object";
            let hash = format!("{:x}", Sha1::digest(bytes));
            let object_path = assets.join("objects").join(&hash[..2]).join(&hash);
            fs::create_dir_all(object_path.parent().unwrap())?;
            fs::write(&object_path, bytes)?;
            let index = serde_json::to_vec(&serde_json::json!({
                "virtual": virtual_assets,
                "map_to_resources": map_to_resources,
                "objects": {
                    "blocked/error.ogg": { "hash": hash, "size": bytes.len() },
                    "sound/custom.ogg": { "hash": hash, "size": bytes.len() },
                    "sound/missing.ogg": { "hash": hash, "size": bytes.len() }
                }
            }))?;
            fs::create_dir_all(assets.join("indexes"))?;
            fs::write(assets.join("indexes/legacy.json"), &index)?;
            fs::create_dir_all(expected.join("sound"))?;
            let custom_asset = root.path().join("custom.ogg");
            fs::write(&custom_asset, "custom")?;
            fs::hard_link(&custom_asset, expected.join("sound/custom.ogg"))?;
            fs::write(expected.join("unindexed.txt"), "leave alone")?;
            fs::write(expected.join("blocked"), "directory conflict")?;
            let source = AssetIndexDownload {
                id: "legacy".into(),
                file: Download {
                    sha1: format!("{:x}", Sha1::digest(&index)),
                    size: index.len() as u64,
                    url: String::new(),
                },
            };
            let client = crate::system::http::direct_test_client(Duration::from_secs(2));
            let cancelled = AtomicBool::new(true);
            let install = || install_assets_with_resource_base_and_progress(
                &client, &source, &assets, &cancelled, 1, |_, _| {},
                None, DEFAULT_RESOURCE_BASE, 0,
            );
            assert!(install().is_err());
            assert!(!expected.join("sound/missing.ogg").exists());
            cancelled.store(false, Ordering::Relaxed);
            let index = install()?;
            assert!(!expected.join("sound/missing.ogg").exists());
            let warnings = std::cell::RefCell::new(Vec::new());
            let rebuilt = reconstruct_legacy_assets(
                index, &source.id, &assets, &game_dir, &cancelled,
                |message| { warnings.borrow_mut().push(message.to_owned()); Ok(()) },
            )?;
            assert_eq!(rebuilt.as_deref(), Some(expected.as_path()));
            assert!(warnings.borrow()[0].contains("Failed to reconstruct Minecraft assets"));
            assert_eq!(fs::read(expected.join("sound/custom.ogg"))?, b"custom");
            assert_eq!(fs::read(custom_asset)?, b"custom");
            assert_eq!(fs::read(expected.join("sound/missing.ogg"))?, bytes);
            assert_eq!(fs::read(expected.join("unindexed.txt"))?, b"leave alone");
            assert!(!other.exists());
            assert_eq!(fs::read(&object_path)?, bytes);
        }
        Ok(())
    }

    #[test]
    fn install_assets_with_progress_uses_single_retry_layer_and_reports_source() -> Result<()> {
        use std::io::{BufRead, BufReader, Write};
        use std::net::TcpListener;
        use std::sync::Arc;
        use std::sync::atomic::AtomicUsize;

        use crate::system::progress::{RetryDecision, TaskProgress, TaskStepState};

        let dir = tempfile::tempdir()?;
        let assets_dir = dir.path().join("assets");

        let cached_asset = b"cached-asset-payload";
        let cached_hash = format!("{:x}", Sha1::digest(cached_asset));
        let cached_path = assets_dir.join("objects").join(&cached_hash[..2]).join(&cached_hash);
        fs::create_dir_all(cached_path.parent().unwrap())?;
        fs::write(&cached_path, cached_asset)?;

        let asset1 = b"asset-one-body";
        let hash1 = format!("{:x}", Sha1::digest(asset1));
        let asset2 = b"asset-two-body";
        let hash2 = format!("{:x}", Sha1::digest(asset2));
        let fail_hash = "deadbeef".repeat(5);
        let failed_object = assets_dir.join("objects").join(&fail_hash[..2]).join(&fail_hash);

        let index_ok_json = serde_json::to_vec(&serde_json::json!({
            "objects": {
                "sound/cached.ogg": { "hash": cached_hash, "size": cached_asset.len() },
                "sound/one.ogg": { "hash": hash1, "size": asset1.len() },
                "sound/two.ogg": { "hash": hash2, "size": asset2.len() }
            }
        }))?;
        let index_fail_json = serde_json::to_vec(&serde_json::json!({
            "objects": {
                "sound/fail.ogg": { "hash": fail_hash, "size": 12 }
            }
        }))?;

        let listener = TcpListener::bind("127.0.0.1:0")?;
        let addr = listener.local_addr()?;
        let fail_hits = Arc::new(AtomicUsize::new(0));
        let fail_hits_s = Arc::clone(&fail_hits);

        let index_ok_srv = index_ok_json.clone();
        let index_fail_srv = index_fail_json.clone();
        let hash1_srv = hash1.clone();
        let hash2_srv = hash2.clone();
        // Requests: index_ok (1) + asset1 (1) + asset2 (1) + index_fail (1) + fail_hash x3 = 7 requests.
        let server = thread::spawn(move || {
            for _ in 0..7 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(&mut stream);
                let mut req_line = String::new();
                reader.read_line(&mut req_line).unwrap();
                let mut line = String::new();
                while reader.read_line(&mut line).unwrap() > 0 {
                    if line == "\r\n" || line == "\n" {
                        break;
                    }
                    line.clear();
                }
                let send_bytes = |s: &mut std::net::TcpStream, status: &str, body: &[u8]| {
                    let hdr = format!(
                        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    s.write_all(hdr.as_bytes()).unwrap();
                    s.write_all(body).unwrap();
                };
                if req_line.contains("/index-ok.json") {
                    send_bytes(&mut stream, "200 OK", &index_ok_srv);
                } else if req_line.contains("/index-fail.json") {
                    send_bytes(&mut stream, "200 OK", &index_fail_srv);
                } else if req_line.contains(&format!("/asset-mirror/{}/{hash1_srv} ", &hash1_srv[..2])) {
                    send_bytes(&mut stream, "200 OK", asset1);
                } else if req_line.contains(&format!("/asset-mirror/{}/{hash2_srv} ", &hash2_srv[..2])) {
                    send_bytes(&mut stream, "200 OK", asset2);
                } else if req_line.contains(&format!("/asset-mirror/{}/{fail_hash} ", &fail_hash[..2])) {
                    let hit = fail_hits_s.fetch_add(1, Ordering::Relaxed);
                    if hit == 0 {
                        send_bytes(&mut stream, "200 OK", b"invalid hash");
                    } else {
                        send_bytes(&mut stream, "502 Bad Gateway", b"");
                    }
                } else {
                    send_bytes(&mut stream, "404 Not Found", b"");
                }
            }
        });

        let client = crate::system::http::direct_test_client(Duration::from_secs(5));
        let base_url = format!("http://{addr}/asset-mirror/");
        let _config = http::test_config_guard();
        http::configure(http::HttpConfig {
            download_servers: download_servers::DownloadServers::from_settings("", &base_url, ""),
            ..Default::default()
        });

        // Part A: happy path with 1 cached + 2 missing objects.
        let source_ok = AssetIndexDownload {
            id: "test-ok".to_owned(),
            file: Download {
                sha1: format!("{:x}", Sha1::digest(&index_ok_json)),
                size: index_ok_json.len() as u64,
                url: format!("http://{addr}/index-ok.json"),
            },
        };
        fs::create_dir_all(assets_dir.join("indexes"))?;
        let stale_index = assets_dir.join("indexes/test-ok.json");
        fs::write(&stale_index, vec![b' '; index_ok_json.len()])?;
        let progress_ok = TaskProgress::noop();
        let mut seen_callbacks = Vec::new();
        install_assets_with_progress(
            &client,
            &source_ok,
            &assets_dir,
            progress_ok.cancelled_flag(),
            2,
            |done, total| seen_callbacks.push((done, total)),
            Some(&progress_ok),
        )?;
        assert_eq!(seen_callbacks, [(1, 3), (2, 3), (3, 3)]);
        assert_eq!(fs::read(&stale_index)?, index_ok_json);
        let snap_ok = progress_ok.snapshot();
        assert!(snap_ok.is_multi_step);
        assert_eq!(snap_ok.status, "Getting the asset files from 127.0.0.1...");
        assert_eq!(snap_ok.details, "2 out of 2 complete");
        assert_eq!(snap_ok.current, 2);
        assert_eq!(snap_ok.total, Some(2));
        assert!(
            snap_ok
                .steps
                .iter()
                .filter(|s| s.status.contains(&hash1) || s.status.contains(&hash2))
                .all(|s| s.state == TaskStepState::Succeeded)
        );
        assert_eq!(
            fs::read(assets_dir.join("objects").join(&hash1[..2]).join(&hash1))?,
            asset1
        );
        assert_eq!(
            fs::read(assets_dir.join("objects").join(&hash2[..2]).join(&hash2))?,
            asset2
        );

        // Part B: failing asset with retry_limit = 2 => exactly 3 attempts + RetryDecision::Abort.
        let source_fail = AssetIndexDownload {
            id: "test-fail".to_owned(),
            file: Download {
                sha1: format!("{:x}", Sha1::digest(&index_fail_json)),
                size: index_fail_json.len() as u64,
                url: format!("http://{addr}/index-fail.json"),
            },
        };
        let progress_fail = TaskProgress::noop();
        let p_ui = Arc::clone(&progress_fail);
        let ui_thread = thread::spawn(move || {
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            loop {
                if let Some(prompt) = p_ui.snapshot().retry_prompt {
                    assert_eq!(prompt.attempt, 3);
                    assert_eq!(prompt.total_requests, 1);
                    assert_eq!(prompt.failed_requests.len(), 1);
                    p_ui.resolve_retry(RetryDecision::Abort);
                    break;
                }
                assert!(std::time::Instant::now() < deadline);
                thread::sleep(Duration::from_millis(5));
            }
        });
        let err = install_assets_with_resource_base_and_progress(
            &client,
            &source_fail,
            &assets_dir,
            progress_fail.cancelled_flag(),
            1,
            |_, _| {},
            Some(&progress_fail),
            &base_url,
            2,
        )
        .err().context("Expected failed asset download")?;
        ui_thread.join().unwrap();
        server.join().unwrap();
        assert!(err.to_string().contains("502") || err.to_string().contains("failed"));
        assert!(!failed_object.exists());
        assert_eq!(fs::read(&cached_path)?, cached_asset);
        assert_eq!(
            fail_hits.load(Ordering::Relaxed),
            3,
            "asset download with retry_limit=2 must perform 3 total attempts"
        );
        Ok(())
    }
}
