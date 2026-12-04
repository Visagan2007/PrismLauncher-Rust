use std::borrow::Cow;
use std::collections::{BTreeMap, HashSet};
use std::fmt::LowerHex;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use md5::Md5;
use regex::Regex;
use reqwest::Url;
use reqwest::blocking::{Client, Response};
use reqwest::redirect::Policy;
use sha1::digest::Output;
use sha1::{Digest, Sha1};
use tempfile::NamedTempFile;
use zip::ZipArchive;

use crate::forge::PreparedForge;
use crate::system::http::{self, DynamicClientCache};

use super::library_order::{self, LibraryKind, ordered_libraries};
use super::models::{
    AssetIndex, AssetIndexDownload, AssetObject, Download, Library, LibraryDownload, LoaderProfile,
    Logging, MavenCoordinate, MavenLibrary, Platform, Rule, RuleAction,
};
use super::{DOWNLOAD_ATTEMPTS, MAVEN_LIBRARY_LIMIT, METADATA_LIMIT, NATIVE_FILE_LIMIT};

pub(super) fn download_client() -> Result<Client> {
    static CLIENT: DynamicClientCache = DynamicClientCache::new();
    CLIENT
        .get_or_init(|| {
            http::client_builder(http::configured_timeout())?
                .https_only(true)
                .redirect(Policy::custom(|attempt| {
                    if attempt.previous().len() >= 5 || !trusted_download(attempt.url()) {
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

pub(super) fn trusted_download(url: &Url) -> bool {
    url.scheme() == "https"
        && url.username().is_empty()
        && url.password().is_none()
        && url.port_or_known_default() == Some(443)
        && matches!(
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
            )
        )
}

pub(super) fn get(client: &Client, url: &str) -> Result<Response> {
    get_within(client, &parse_download_url(url)?, None)
}

fn parse_download_url(url: &str) -> Result<Url> {
    let url = Url::parse(url).context("Parse Minecraft download URL")?;
    ensure!(
        trusted_download(&url),
        "Unrecognized Minecraft download URL {url}"
    );
    Ok(url)
}

/// `timeout` replaces the client-wide limit for large files on slow links.
fn get_within(client: &Client, url: &Url, timeout: Option<Duration>) -> Result<Response> {
    let mut request = client.get(url.clone());
    if let Some(timeout) = timeout {
        request = request.timeout(timeout);
    }
    request
        .send()
        .and_then(Response::error_for_status)
        .with_context(|| format!("Download {url}"))
}

/// Time allowed for a whole transfer: a fixed allowance plus the expected size
/// at a floor of 128 KiB/s.
fn transfer_timeout(limit: u64) -> Duration {
    Duration::from_secs((30 + limit / (128 * 1024)).min(60 * 60))
}

/// Reads a JSON file through a size cap in one buffered pass. Handing a bare
/// `File` to `serde_json::from_reader` costs a syscall per byte.
pub(super) fn read_json_file<T: serde::de::DeserializeOwned>(path: &Path, limit: u64) -> Result<T> {
    let mut body = Vec::new();
    File::open(path)
        .with_context(|| format!("Open {}", path.display()))?
        .take(limit + 1)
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
    let body = crate::system::http::read_limited_bytes(get(client, url)?, METADATA_LIMIT, None)?;
    serde_json::from_slice(&body).with_context(|| format!("Parse metadata {url}"))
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
    let checksum_url = format!("{url}.sha1");
    read_maven_sha1(get(client, &checksum_url)?)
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

fn install_loader_library(
    client: &Client,
    lib: &MavenLibrary,
    coordinate: &MavenCoordinate<'_>,
    path: &Path,
    cancelled: &AtomicBool,
) -> Result<()> {
    check_cancelled(cancelled)?;
    let file = coordinate.file_name();
    let raw_url = lib.url.trim();
    let normalized_base = if raw_url.is_empty() {
        crate::build_config::endpoints::minecraft_libraries_cdn()
    } else if let Some(rest) = raw_url.strip_prefix("http://repo.maven.apache.org/") {
        format!("https://repo.maven.apache.org/{rest}")
    } else {
        raw_url.to_owned()
    };
    let url = extend_url(
        &normalized_base,
        coordinate.directory_parts().chain([file.as_str()]),
    )?;
    ensure!(
        matches!(
            url.host_str(),
            Some(
                "maven.fabricmc.net"
                    | "maven.quiltmc.org"
                    | "repo.maven.apache.org"
                    | "repo1.maven.org"
                    | "libraries.minecraft.net"
                    | "dl.liteloader.com"
            )
        ),
        "Unsupported loader library repository {}",
        lib.url
    );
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
    verified_download(
        client,
        &source.url,
        &source.sha1,
        Some(source.size),
        source.size,
        path,
        cancelled,
    )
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
    let mut body = get_within(client, url, Some(transfer_timeout(limit)))?;
    ensure!(
        body.status().is_success(),
        "Unexpected download response for {url}"
    );
    let (length, actual_hash) = copy_hash(&mut body, &mut file, limit, cancelled)
        .with_context(|| format!("Read Minecraft download {url}"))?;
    ensure!(
        size.is_none_or(|size| size == length) && actual_hash.eq_ignore_ascii_case(hash),
        "Minecraft download failed its integrity check: {url}"
    );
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
    let mut body = get_within(client, &url, Some(transfer_timeout(limit)))?;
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
            if os.name.as_deref().is_some_and(|name| name != platform.name)
                || os.arch.as_deref().is_some_and(|arch| arch != platform.arch)
            {
                continue;
            }
            if let Some(pattern) = &os.version
                && !Regex::new(pattern)
                    .context("Invalid Minecraft OS version rule")?
                    .is_match(&platform.version)
            {
                continue;
            }
        }
        allowed = matches!(rule.action, RuleAction::Allow);
    }
    Ok(allowed)
}

fn native_artifact_matches(name: &str, platform: &Platform) -> bool {
    let Some(classifier) = name
        .split(':')
        .nth(3)
        .filter(|name| name.starts_with("natives-"))
    else {
        return true;
    };
    let arch = match platform.arch.as_str() {
        "aarch64" | "arm64" => "arm64",
        "arm" | "arm32" | "armv7l" => "arm32",
        "i386" | "i686" | "x86" => "x86",
        _ => "x64",
    };
    match classifier.rsplit('-').next() {
        Some("arm64") => arch == "arm64",
        Some("arm32") => arch == "arm32",
        Some("x86") => arch == "x86",
        Some("riscv64") => platform.arch == "riscv64",
        _ => arch == "x64",
    }
}

pub(super) enum LaunchLibrary<'a> {
    Mojang(&'a Library),
    Loader(&'a MavenLibrary),
    Prepared(&'a Path),
}

pub(super) enum PatchLibrary {
    Mojang(Library),
    Loader(MavenLibrary),
    Local(PathBuf),
}

pub(super) fn parse_patch_libraries(
    values: &[serde_json::Value],
    instance_libraries: &Path,
) -> Result<Vec<PatchLibrary>> {
    let mut parsed = Vec::with_capacity(values.len());
    for value in values {
        if value["MMC-hint"].as_str() == Some("local") {
            let filename = value["MMC-filename"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .context("Local patch library is missing MMC-filename")?;
            let path = instance_libraries.join(relative(filename)?);
            ensure!(
                path.is_file(),
                "Local patch library {} is missing at {}",
                filename,
                path.display()
            );
            parsed.push(PatchLibrary::Local(path));
            continue;
        }
        if value.get("downloads").is_some() {
            let lib: Library = serde_json::from_value(value.clone())
                .context("Parse Mojang-format patch library")?;
            parsed.push(PatchLibrary::Mojang(lib));
        } else {
            let lib: MavenLibrary = serde_json::from_value(value.clone())
                .context("Parse Maven-format patch library")?;
            parsed.push(PatchLibrary::Loader(lib));
        }
    }
    Ok(parsed)
}

pub(super) fn install_patch_libraries(
    client: &Client,
    libraries: &[PatchLibrary],
    destination: &Path,
    natives: Option<&Path>,
    platform: &Platform,
    cancelled: &AtomicBool,
) -> Result<Vec<PathBuf>> {
    let mut paths = Vec::new();
    for lib in libraries {
        check_cancelled(cancelled)?;
        match lib {
            PatchLibrary::Mojang(library) => {
                if !allowed(library.rules.as_deref(), platform)? {
                    continue;
                }
                if let Some(artifact) = &library.downloads.artifact {
                    let path = destination.join(relative(&artifact.path)?);
                    download(client, &artifact.file, &path, cancelled)?;
                    paths.push(path);
                }
                if let Some(classifier) = library.natives.get(platform.name) {
                    let bits = if matches!(
                        platform.arch.as_str(),
                        "x86" | "i386" | "i686" | "arm" | "arm32" | "armv7l"
                    ) {
                        "32"
                    } else {
                        "64"
                    };
                    let classifier = classifier.replace("${arch}", bits);
                    if let Some(artifact) = library.downloads.classifiers.get(&classifier) {
                        let path = destination.join(relative(&artifact.path)?);
                        download(client, &artifact.file, &path, cancelled)?;
                        if let Some(natives) = natives {
                            extract_natives(&path, natives, &library.extract.exclude, cancelled)?;
                        }
                    }
                }
            }
            PatchLibrary::Loader(library) => {
                if !allowed(library.rules.as_deref(), platform)? {
                    continue;
                }
                let coordinate = MavenCoordinate::parse(&library.name)?;
                let path = loader_library_path(&coordinate, destination);
                install_loader_library(client, library, &coordinate, &path, cancelled)?;
                paths.push(path);
            }
            PatchLibrary::Local(path) => {
                paths.push(path.clone());
            }
        }
    }
    Ok(paths)
}

pub(super) fn select_libraries<'a>(
    mojang: &'a [Library],
    loader: Option<&'a LoaderProfile>,
    forge: Option<&'a PreparedForge>,
    platform: &Platform,
) -> Result<library_order::LibraryOrder<LaunchLibrary<'a>>> {
    let mut candidates = Vec::new();
    for library in mojang {
        if !allowed(library.rules.as_deref(), platform)? {
            continue;
        }
        let kind = if library.natives.contains_key(platform.name) {
            LibraryKind::Native
        } else if library.natives.is_empty()
            && library.downloads.artifact.is_some()
            && native_artifact_matches(&library.name, platform)
        {
            LibraryKind::Regular
        } else {
            continue;
        };
        candidates.push((library.name.as_str(), kind, LaunchLibrary::Mojang(library)));
    }
    if let Some(profile) = loader {
        for library in &profile.libraries {
            if allowed(library.rules.as_deref(), platform)? {
                candidates.push((
                    library.name.as_str(),
                    LibraryKind::Regular,
                    LaunchLibrary::Loader(library),
                ));
            }
        }
    }
    if let Some(profile) = forge {
        candidates.extend(profile.classpath.iter().map(|(name, path)| {
            (
                name.as_str(),
                LibraryKind::Regular,
                LaunchLibrary::Prepared(path),
            )
        }));
    }
    Ok(ordered_libraries(candidates))
}

pub(super) fn install_libraries(
    client: &Client,
    libraries: library_order::LibraryOrder<LaunchLibrary<'_>>,
    platform: &Platform,
    destination: &Path,
    natives: Option<&Path>,
    cancelled: &AtomicBool,
    workers: usize,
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
        name.starts_with("org.lwjgl:lwjgl:") || name.starts_with("org.lwjgl.lwjgl:lwjgl-platform:")
    };
    for library in libraries.regular {
        check_cancelled(cancelled)?;
        let path = match library {
            LaunchLibrary::Mojang(library) => {
                let lwjgl = is_lwjgl(&library.name);
                has_lwjgl |= lwjgl;
                has_lwjgl_native |= lwjgl && library.name.contains(":natives-");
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
                has_lwjgl_native |= is_lwjgl(&library.name) && library.name.contains(":natives-");
                let coordinate = MavenCoordinate::parse(&library.name)?;
                let path = loader_library_path(&coordinate, destination);
                transfers.push((path.clone(), Payload::Loader(library, coordinate)));
                path
            }
            LaunchLibrary::Prepared(path) => path.to_path_buf(),
        };
        if added_paths.insert(path.clone()) {
            paths.push(path);
        }
    }
    for library in libraries.native {
        let LaunchLibrary::Mojang(library) = library else {
            bail!("Unsupported native library source");
        };
        let lwjgl = is_lwjgl(&library.name);
        if let Some(classifier) = library.natives.get(platform.name) {
            let bits = if matches!(
                platform.arch.as_str(),
                "x86" | "i386" | "i686" | "arm" | "arm32" | "armv7l"
            ) {
                "32"
            } else {
                "64"
            };
            let classifier = classifier.replace("${arch}", bits);
            if lwjgl
                && matches!(platform.arch.as_str(), "aarch64" | "arm64")
                && !classifier.ends_with("arm64")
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
        }
    }
    ensure!(
        !has_lwjgl || has_lwjgl_native,
        "Minecraft has no LWJGL native library for {} on {}",
        platform.arch,
        platform.name
    );

    // Coordinates can share a destination, including on a case-insensitive
    // filesystem. Keep those profiles in metadata order to avoid racing writes.
    let mut destinations = HashSet::new();
    let unique_destinations = transfers
        .iter()
        .all(|(path, _)| destinations.insert(path.to_string_lossy().to_lowercase()));
    let transfer = |(path, payload): &(PathBuf, Payload<'_>)| match payload {
        Payload::Mojang(file) => download(client, file, path, cancelled),
        Payload::Loader(library, coordinate) => {
            install_loader_library(client, library, coordinate, path, cancelled)
        }
    };
    if let Some(natives) = natives.filter(|_| !unique_destinations) {
        // Older profiles can also reuse a native archive path. Extract it
        // immediately after its transfer, before a later entry can replace it.
        let regular_count = transfers.len() - extractions.len();
        for job in &transfers[..regular_count] {
            transfer(job)?;
        }
        for (job, (path, excludes)) in transfers[regular_count..].iter().zip(extractions) {
            transfer(job)?;
            extract_natives(&path, natives, excludes, cancelled)?;
        }
    } else {
        http::download_batch(
            &transfers,
            if unique_destinations { workers } else { 1 },
            transfer,
            |_| {},
        )?;
        if let Some(natives) = natives {
            for (path, excludes) in extractions {
                extract_natives(&path, natives, excludes, cancelled)?;
            }
        }
    }
    check_cancelled(cancelled)?;
    Ok(paths)
}

fn extract_natives(
    archive: &Path,
    destination: &Path,
    excludes: &[String],
    cancelled: &AtomicBool,
) -> Result<()> {
    let mut archive =
        ZipArchive::new(File::open(archive)?).context("Open native library archive")?;
    for i in 0..archive.len() {
        check_cancelled(cancelled)?;
        let mut file = archive.by_index(i)?;
        if file.is_dir()
            || file.name().starts_with("META-INF/")
            || excludes.iter().any(|p| file.name().starts_with(p))
        {
            continue;
        }
        let path = destination.join(relative(file.name())?);
        ensure!(
            file.unix_mode()
                .is_none_or(|mode| mode & 0o170000 != 0o120000),
            "Native library archive contains a symbolic link"
        );
        ensure!(
            file.size() <= NATIVE_FILE_LIMIT,
            "Native library archive entry {} is too large",
            file.name()
        );
        fs::create_dir_all(path.parent().context("Native library path has no parent")?)?;
        // The declared size can lie, so the copy itself is capped too.
        let written = io::copy(
            &mut (&mut file).take(NATIVE_FILE_LIMIT + 1),
            &mut File::create(path)?,
        )?;
        ensure!(
            written <= NATIVE_FILE_LIMIT,
            "Native library archive entry {} is too large",
            file.name()
        );
    }
    Ok(())
}

pub(super) fn install_assets(
    client: &Client,
    source: &AssetIndexDownload,
    assets: &Path,
    game_dir: &Path,
    cancelled: &AtomicBool,
    workers: usize,
    mut progress: impl FnMut(usize, usize),
) -> Result<Option<PathBuf>> {
    let id = segment(&source.id)?;
    let index_path = assets.join("indexes").join(format!("{id}.json"));
    download(client, &source.file, &index_path, cancelled)
        .context("Download Minecraft asset index")?;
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
    http::download_batch(
        &unique,
        workers,
        |object| install_asset_object(client, &objects, object, cancelled),
        |completed| progress(completed, unique.len()),
    )?;
    check_cancelled(cancelled)?;
    let virtual_path = index
        .virtual_assets
        .then(|| assets.join("virtual").join(id));
    let resources = index.map_to_resources.then(|| game_dir.join("resources"));
    if virtual_path.is_some() || resources.is_some() {
        for (name, object) in &index.objects {
            check_cancelled(cancelled)?;
            check_hash(&object.hash)?;
            let relative = relative(name)?;
            let source = objects.join(&object.hash[..2]).join(&object.hash);
            if let Some(root) = &virtual_path {
                let path = root.join(&relative);
                if !has_size(&path, object.size) {
                    copy_asset(&source, &path, false)?;
                }
            }
            if let Some(root) = &resources {
                let path = root.join(&relative);
                if !path.exists() {
                    copy_asset(&source, &path, true)?;
                }
            }
        }
    }
    check_cancelled(cancelled)?;
    Ok(virtual_path.or(resources))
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

fn copy_asset(source: &Path, path: &Path, preserve: bool) -> Result<()> {
    let parent = path.parent().context("Asset path has no parent")?;
    fs::create_dir_all(parent)?;
    let mut file = NamedTempFile::new_in(parent)?;
    io::copy(&mut File::open(source)?, &mut file)?;
    if preserve {
        match file.persist_noclobber(path) {
            Ok(_) => {}
            Err(err) if err.error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(err) => return Err(err.into()),
        }
    } else {
        file.persist(path)?;
    }
    Ok(())
}

pub(super) fn install_log_configuration(
    client: &Client,
    logging: Option<&Logging>,
    assets: &Path,
    cancelled: &AtomicBool,
) -> Result<Option<String>> {
    let Some(logging) = logging else {
        return Ok(None);
    };
    let path = assets
        .join("log_configs")
        .join(segment(&logging.client.file.id)?);
    download(client, &logging.client.file.download, &path, cancelled)
        .context("Install Minecraft logging configuration")?;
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
}
