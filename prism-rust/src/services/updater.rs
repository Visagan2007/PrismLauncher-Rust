use std::io::{Read, Write};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use reqwest::{Url, blocking::Client, redirect::Policy};
use semver::Version;
use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::build_config::{self, APP_VERSION, endpoints};
use crate::system::http;

const PAGE_SIZE: usize = 30;
const MAX_PAGES: usize = 10;
const MAX_RELEASE_PAGE: u64 = 8 * 1024 * 1024;
const MAX_CHECKSUM: u64 = 64 * 1024;
const MAX_BINARY: u64 = 256 * 1024 * 1024;
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(30);

type LauncherVersion = Version;

fn parse_version(tag: &str) -> Option<LauncherVersion> {
    let tag = tag.strip_prefix(['v', 'V']).unwrap_or(tag);
    let core_end = tag.find(['-', '+']).unwrap_or(tag.len());
    let (core, suffix) = tag.split_at(core_end);
    if core.bytes().filter(|&byte| byte == b'.').count() == 1 {
        return Version::parse(&format!("{core}.0{suffix}")).ok();
    }
    Version::parse(tag).ok()
}

#[derive(Debug, Deserialize)]
struct Release {
    tag_name: String,
    #[serde(rename = "name")]
    _name: Option<String>,
    body: Option<String>,
    html_url: String,
    draft: bool,
    prerelease: bool,
    #[serde(rename = "published_at")]
    _published_at: Option<String>,
    #[serde(rename = "created_at")]
    _created_at: Option<String>,
    assets: Vec<Asset>,
}

#[derive(Debug, Clone, Deserialize)]
struct Asset {
    name: String,
    size: u64,
    browser_download_url: String,
    digest: Option<String>,
}

#[derive(Debug, Clone)]
pub(crate) struct AvailableUpdate {
    pub tag: String,
    pub version: LauncherVersion,
    pub body: String,
    pub releases_url: Url,
    asset: Asset,
    checksum: Option<Asset>,
    allow_loopback: bool,
}

fn select_asset<'a>(assets: &'a [Asset], os: &str, arch: &str) -> Option<&'a Asset> {
    if !matches!(os, "windows" | "linux" | "macos") || !matches!(arch, "x86_64" | "aarch64") {
        return None;
    }
    let token = format!("{os}-{arch}");
    let extension = if os == "windows" { ".exe" } else { "" };
    let canonical = format!("PrismLauncher-Rust-{token}{extension}");
    assets
        .iter()
        .find(|asset| asset.name == canonical)
        .or_else(|| {
            assets.iter().find(|asset| {
                let name = asset.name.to_ascii_lowercase();
                let Some(stem) = name.strip_suffix(extension) else {
                    return false;
                };
                let excluded = [
                    ".sha256",
                    ".sig",
                    ".asc",
                    ".zsync",
                    ".zip",
                    ".tar.gz",
                    ".appimage",
                    ".dmg",
                    ".msi",
                    ".exe",
                ];
                !excluded.iter().any(|suffix| stem.ends_with(suffix))
                    && stem.match_indices(&token).any(|(index, _)| {
                        let (prefix, suffix) = (&stem[..index], &stem[index + token.len()..]);
                        (prefix.is_empty() || prefix.ends_with(['-', '_', '.']))
                            && (suffix.is_empty() || suffix.starts_with(['-', '_', '.']))
                    })
            })
        })
}

fn select_release(
    releases: Vec<Release>,
    os: &str,
    arch: &str,
    current: &LauncherVersion,
    allow_prereleases: bool,
    skipped_tags: &[String],
) -> Option<(Release, LauncherVersion)> {
    releases
        .into_iter()
        .filter_map(|release| {
            let version = parse_version(&release.tag_name)?;
            if release.draft
                || (!allow_prereleases && (release.prerelease || !version.pre.is_empty()))
                || skipped_tags.contains(&release.tag_name)
                || !version.cmp_precedence(current).is_gt()
                || select_asset(&release.assets, os, arch).is_none()
            {
                return None;
            }
            Some((release, version))
        })
        .max_by(|(_, left), (_, right)| left.cmp_precedence(right))
}

fn loopback_http(url: &Url) -> bool {
    url.scheme() == "http" && matches!(url.host_str(), Some("127.0.0.1" | "localhost"))
}

fn allowed_url(url: &Url, allow_loopback: bool) -> bool {
    url.host_str().is_some()
        && url.username().is_empty()
        && url.password().is_none()
        && (url.scheme() == "https" || (allow_loopback && loopback_http(url)))
}

fn checked_url(url: &str, allow_loopback: bool) -> Result<Url> {
    let url = Url::parse(url).context("Invalid updater URL")?;
    ensure!(
        allowed_url(&url, allow_loopback),
        "Updater URLs must use HTTPS"
    );
    Ok(url)
}

fn loopback_policy() -> Policy {
    let default = Policy::default();
    Policy::custom(move |attempt| {
        if allowed_url(attempt.url(), true)
            && !(loopback_http(attempt.url())
                && attempt
                    .previous()
                    .last()
                    .is_some_and(|url| url.scheme() == "https"))
        {
            default.redirect(attempt)
        } else {
            attempt.error("Updater redirect to an insecure URL")
        }
    })
}

pub(crate) fn check(
    allow_prereleases: bool,
    skipped_tags: &[String],
) -> Result<Option<AvailableUpdate>> {
    let endpoint = endpoints::updater_releases_api()?;
    let allow_loopback = cfg!(test)
        || (std::env::var("PRISM_UPDATER_RELEASES_API_URL").is_ok()
            && Url::parse(&endpoint).is_ok_and(|url| loopback_http(&url)));
    let endpoint = checked_url(&endpoint, allow_loopback)?;
    let client = if loopback_http(&endpoint) {
        http::client_builder(http::configured_timeout())?
            .redirect(loopback_policy())
            .build()?
    } else {
        http::api_client()?
    };
    check_releases(
        &client,
        endpoint,
        allow_loopback,
        allow_prereleases,
        skipped_tags,
        std::env::consts::OS,
        std::env::consts::ARCH,
    )
}

fn check_releases(
    client: &Client,
    endpoint: Url,
    allow_loopback: bool,
    allow_prereleases: bool,
    skipped_tags: &[String],
    os: &str,
    arch: &str,
) -> Result<Option<AvailableUpdate>> {
    let current = parse_version(APP_VERSION).expect("Cargo package version is SemVer");
    let mut releases = Vec::new();
    for page in 1..=MAX_PAGES {
        let response = client
            .get(endpoint.clone())
            .query(&[("per_page", PAGE_SIZE), ("page", page)])
            .header("Accept", "application/vnd.github+json")
            .header("X-GitHub-Api-Version", "2022-11-28")
            .header("User-Agent", build_config::user_agent())
            .send()
            .context("Request GitHub releases")?
            .error_for_status()
            .context("GitHub releases request failed")?;
        ensure!(
            allowed_url(response.url(), allow_loopback),
            "Invalid updater response URL"
        );
        let body = http::read_limited_bytes(response, MAX_RELEASE_PAGE, None)?;
        let entries: Vec<Release> =
            serde_json::from_slice(&body).context("Read GitHub releases")?;
        let last_page = entries.len() < PAGE_SIZE;
        releases.extend(entries);
        if last_page {
            break;
        }
    }
    let Some((release, version)) = select_release(
        releases,
        os,
        arch,
        &current,
        allow_prereleases,
        skipped_tags,
    ) else {
        return Ok(None);
    };
    let asset = select_asset(&release.assets, os, arch).expect("release has a matching asset");
    checked_url(&asset.browser_download_url, allow_loopback)?;
    let sidecar_name = format!("{}.sha256", asset.name);
    let checksum = release
        .assets
        .iter()
        .find(|file| file.name == sidecar_name)
        .or_else(|| {
            release
                .assets
                .iter()
                .find(|file| file.name == "SHA256SUMS.txt")
        })
        .cloned();
    Ok(Some(AvailableUpdate {
        tag: release.tag_name,
        version,
        body: release.body.unwrap_or_default(),
        releases_url: checked_url(&release.html_url, allow_loopback)?,
        asset: asset.clone(),
        checksum,
        allow_loopback,
    }))
}

fn sha256_hex(hash: &str) -> Option<String> {
    (hash.len() == 64 && hash.bytes().all(|byte| byte.is_ascii_hexdigit()))
        .then(|| hash.to_ascii_lowercase())
}

fn parse_checksum(contents: &str, filename: &str, sidecar: bool) -> Option<String> {
    if sidecar && let Some(hash) = sha256_hex(contents.trim()) {
        return Some(hash);
    }
    contents.lines().find_map(|line| {
        let (hash, file) = line.split_once(char::is_whitespace)?;
        let file = file.trim().trim_start_matches('*');
        let file = file.strip_prefix("./").unwrap_or(file);
        (file == filename).then(|| sha256_hex(hash)).flatten()
    })
}

#[derive(Default)]
pub(crate) struct DownloadProgress {
    pub bytes: AtomicU64,
    pub total: AtomicU64,
    pub cancel: AtomicBool,
}

impl AvailableUpdate {
    pub(crate) fn download(
        &self,
        file: &mut impl Write,
        progress: &DownloadProgress,
        wake: impl Fn(),
    ) -> Result<()> {
        let mut builder = http::client_builder(DOWNLOAD_TIMEOUT.max(http::configured_timeout()))?;
        builder = if self.allow_loopback {
            builder.redirect(loopback_policy())
        } else {
            builder.https_only(true)
        };
        self.download_with(&builder.build()?, file, progress, wake)
    }

    fn download_with(
        &self,
        client: &Client,
        file: &mut impl Write,
        progress: &DownloadProgress,
        wake: impl Fn(),
    ) -> Result<()> {
        ensure!(
            self.asset.size <= MAX_BINARY,
            "Update exceeds the 256 MiB size limit"
        );
        ensure!(!progress.cancel.load(Ordering::Relaxed), "Update cancelled");
        let expected = self.expected_checksum(client, &progress.cancel)?;
        ensure!(!progress.cancel.load(Ordering::Relaxed), "Update cancelled");
        let url = checked_url(&self.asset.browser_download_url, self.allow_loopback)?;
        let mut response = client.get(url).send()?.error_for_status()?;
        let length = response.content_length();
        ensure!(
            length.unwrap_or(0) <= MAX_BINARY,
            "Update exceeds the 256 MiB size limit"
        );
        let total = length.unwrap_or(self.asset.size);
        ensure!(
            self.asset.size == 0 || length.is_none_or(|size| size == self.asset.size),
            "Update response length differs from the release asset size"
        );
        progress.total.store(total, Ordering::Relaxed);
        wake();
        let mut hash = Sha256::new();
        let mut received = 0;
        let mut buffer = [0u8; 64 * 1024];
        loop {
            ensure!(!progress.cancel.load(Ordering::Relaxed), "Update cancelled");
            let read = response.read(&mut buffer).context("Read update binary")?;
            if read == 0 {
                break;
            }
            received += read as u64;
            ensure!(
                received <= MAX_BINARY,
                "Update exceeds the 256 MiB size limit"
            );
            ensure!(
                total == 0 || received <= total,
                "Update exceeds its declared size"
            );
            hash.update(&buffer[..read]);
            file.write_all(&buffer[..read])
                .context("Write staged update binary")?;
            progress.bytes.store(received, Ordering::Relaxed);
            wake();
        }
        ensure!(!progress.cancel.load(Ordering::Relaxed), "Update cancelled");
        ensure!(
            total == 0 || received == total,
            "Update download is incomplete"
        );
        ensure!(
            format!("{:x}", hash.finalize()) == expected,
            "Update SHA-256 checksum does not match"
        );
        Ok(())
    }

    fn expected_checksum(&self, client: &Client, cancel: &AtomicBool) -> Result<String> {
        if let Some(checksum) = &self.checksum {
            let url = checked_url(&checksum.browser_download_url, self.allow_loopback)?;
            let response = client.get(url).send()?.error_for_status()?;
            let body = http::read_limited_bytes(response, MAX_CHECKSUM, Some(cancel))?;
            let sidecar = checksum.name != "SHA256SUMS.txt";
            if let Some(hash) =
                parse_checksum(std::str::from_utf8(&body)?, &self.asset.name, sidecar)
            {
                return Ok(hash);
            }
            ensure!(
                !sidecar,
                "Invalid SHA-256 checksum file for {}",
                self.asset.name
            );
        }
        self.asset
            .digest
            .as_deref()
            .and_then(|digest| digest.strip_prefix("sha256:"))
            .and_then(sha256_hex)
            .context("No valid SHA-256 checksum is available for the update")
    }
}

#[cfg(test)]
pub(crate) fn test_update() -> AvailableUpdate {
    AvailableUpdate {
        tag: "v99.2.0".into(),
        version: parse_version("v99.2.0").unwrap(),
        body: "A fix for [launcher startup](https://example.com/).".into(),
        releases_url: Url::parse("https://example.com/releases").unwrap(),
        asset: Asset {
            name: "PrismLauncher-Rust-windows-x86_64.exe".into(),
            size: 0,
            browser_download_url: "https://example.com/launcher.exe".into(),
            digest: None,
        },
        checksum: None,
        allow_loopback: true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::net::TcpListener;
    use std::thread;
    use std::time::Instant;

    #[test]
    fn launcher_tags_use_semver_precedence() {
        assert_eq!(parse_version("V1.2").unwrap().to_string(), "1.2.0");
        assert_eq!(
            parse_version("v1.2-beta.2").unwrap().to_string(),
            "1.2.0-beta.2"
        );
        let ordered = [
            "1.0.0-alpha",
            "1.0.0-alpha.1",
            "1.0.0-alpha.beta",
            "1.0.0-beta",
            "1.0.0-beta.2",
            "1.0.0-beta.11",
            "1.0.0-rc.1",
            "v1.0.0",
            "1.1",
        ];
        for pair in ordered.windows(2) {
            assert!(
                parse_version(pair[0])
                    .unwrap()
                    .cmp_precedence(&parse_version(pair[1]).unwrap())
                    .is_lt()
            );
        }
        assert!(
            parse_version("1.2.3+build.1")
                .unwrap()
                .cmp_precedence(&parse_version("1.2.3").unwrap())
                .is_eq()
        );
        for bad in [
            "nightly",
            "v1",
            "v1.2.3.4",
            "v01.2.3",
            "v1.2.3-rc.01",
            "v1.x",
        ] {
            assert!(parse_version(bad).is_none(), "accepted {bad}");
        }
    }

    fn asset(name: &str) -> Asset {
        Asset {
            name: name.into(),
            ..test_update().asset
        }
    }

    #[test]
    fn standalone_contract_matches_all_six_targets() {
        for os in ["windows", "linux", "macos"] {
            for arch in ["x86_64", "aarch64"] {
                let extension = if os == "windows" { ".exe" } else { "" };
                let canonical = format!("PrismLauncher-Rust-{os}-{arch}{extension}");
                let versioned = format!("PrismLauncher-Rust-v1.2.3-{os}-{arch}{extension}");
                let mut assets = [
                    ".sha256",
                    ".sig",
                    ".asc",
                    ".zsync",
                    ".zip",
                    ".tar.gz",
                    ".AppImage",
                    ".dmg",
                    ".msi",
                ]
                .map(|suffix| asset(&format!("{canonical}{suffix}")))
                .to_vec();
                assets.push(asset(&format!(
                    "PrismLauncher-Rust-{os}-{arch}extra{extension}"
                )));
                assert!(select_asset(&assets, os, arch).is_none());
                assets.push(asset(&versioned));
                assert_eq!(select_asset(&assets, os, arch).unwrap().name, versioned);
                assets.push(asset(&canonical));
                assert_eq!(select_asset(&assets, os, arch).unwrap().name, canonical);
            }
        }
        assert!(
            select_asset(
                &[asset("PrismLauncher-Rust-windows-x86_64")],
                "windows",
                "x86_64"
            )
            .is_none()
        );
        assert!(
            select_asset(
                &[asset("PrismLauncher-Rust-linux-x86_64")],
                "linux",
                "aarch64"
            )
            .is_none()
        );
    }

    fn response(path: &'static str, body: impl Into<Vec<u8>>) -> (&'static str, Vec<u8>) {
        (path, body.into())
    }

    fn mock_server(
        routes: impl FnOnce(&str) -> Vec<(&'static str, Vec<u8>)>,
    ) -> Result<(String, thread::JoinHandle<Result<()>>)> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        listener.set_nonblocking(true)?;
        let base = format!("http://{}", listener.local_addr()?);
        let routes = routes(&base);
        let worker = thread::spawn(move || {
            for (path, body) in routes {
                let deadline = Instant::now() + Duration::from_secs(5);
                let mut stream = loop {
                    match listener.accept() {
                        Ok((stream, _)) => break stream,
                        Err(error)
                            if error.kind() == std::io::ErrorKind::WouldBlock
                                && Instant::now() < deadline =>
                        {
                            thread::sleep(Duration::from_millis(5))
                        }
                        Err(error) => {
                            return Err(error)
                                .with_context(|| format!("Accept request for {path}"));
                        }
                    }
                };
                stream.set_nonblocking(false)?;
                stream.set_read_timeout(Some(Duration::from_secs(5)))?;
                let mut reader = BufReader::new(&mut stream);
                let mut headers = String::new();
                while reader.read_line(&mut headers)? != 0 && !headers.ends_with("\r\n\r\n") {}
                assert_eq!(
                    headers.lines().next(),
                    Some(format!("GET {path} HTTP/1.1").as_str())
                );
                if path.starts_with("/releases") {
                    let lower = headers.to_ascii_lowercase();
                    assert!(lower.contains("accept: application/vnd.github+json"));
                    assert!(lower.contains("x-github-api-version: 2022-11-28"));
                    assert!(headers.contains(build_config::user_agent()));
                }
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {}\r\n\r\n",
                    body.len()
                )?;
                stream.write_all(&body)?;
            }
            Ok(())
        });
        Ok((base, worker))
    }

    fn release_json(base: &str, tag: &str, draft: bool, prerelease: bool) -> serde_json::Value {
        serde_json::json!({
            "tag_name": tag, "name": tag, "body": "Release notes", "html_url": base,
            "draft": draft, "prerelease": prerelease, "created_at": "2026-11-30T00:00:00Z",
            "published_at": "2026-11-30T01:00:00Z",
            "assets": [ {
                "name": "PrismLauncher-Rust-linux-x86_64",
                "size": 7, "browser_download_url": format!("{base}/binary")
            }, {
                "name": "PrismLauncher-Rust-linux-x86_64.sha256",
                "size": 100, "browser_download_url": format!("{base}/sha256")
            } ]
        })
    }

    #[test]
    fn loopback_release_check_paginates_and_downloads_verified_binary() -> Result<()> {
        const BINARY: &[u8] = b"\x7fELFabc";
        let (base, worker) = mock_server(|base| {
            let mut first = vec![release_json(base, "nightly", false, false); PAGE_SIZE];
            first[0] = release_json(base, "v20.2.0", false, false);
            first[1] = release_json(base, "v99.0.0", true, false);
            first[2] = release_json(base, "v80.0.0-rc.1", false, true);
            let second = [
                release_json(base, "v21.0.0", false, false),
                release_json(base, "v22.0", false, false),
            ];
            vec![
                response(
                    "/releases?per_page=30&page=1",
                    serde_json::to_vec(&first).unwrap(),
                ),
                response(
                    "/releases?per_page=30&page=2",
                    serde_json::to_vec(&second).unwrap(),
                ),
                response(
                    "/sha256",
                    format!(
                        "{:x}  PrismLauncher-Rust-linux-x86_64\r\n",
                        Sha256::digest(BINARY)
                    ),
                ),
                response("/binary", BINARY),
            ]
        })?;
        let client = http::direct_test_client(Duration::from_secs(5));
        let update = check_releases(
            &client,
            Url::parse(&format!("{base}/releases"))?,
            true,
            false,
            &["v22.0".into()],
            "linux",
            "x86_64",
        )?
        .context("Missing compatible release")?;
        assert_eq!(update.tag, "v21.0.0");
        assert_eq!(update.body, "Release notes");
        let mut file = tempfile::NamedTempFile::new()?;
        let progress = DownloadProgress::default();
        update.download_with(&client, file.as_file_mut(), &progress, || {})?;
        assert_eq!(std::fs::read(file.path())?, BINARY);
        assert_eq!(progress.total.load(Ordering::Relaxed), 7);
        assert_eq!(progress.bytes.load(Ordering::Relaxed), 7);
        worker.join().unwrap()?;
        Ok(())
    }

    #[test]
    fn release_selection_respects_prereleases_and_can_ignore_skips() -> Result<()> {
        let base = "https://example.com";
        let releases = || {
            serde_json::from_value(serde_json::json!([
                release_json(base, "v8.0", false, false),
                release_json(base, "v9.0-rc.1", false, true),
                release_json(base, "v4.0", false, false),
                release_json(base, "v10.0", true, false),
            ]))
            .unwrap()
        };
        let current = Version::parse("5.0.0")?;
        assert!(
            select_release(
                releases(),
                "linux",
                "x86_64",
                &current,
                false,
                &["v8.0".into()]
            )
            .is_none()
        );
        let (release, _) =
            select_release(releases(), "linux", "x86_64", &current, false, &[]).unwrap();
        assert_eq!(release.tag_name, "v8.0");
        let (release, _) =
            select_release(releases(), "linux", "x86_64", &current, true, &[]).unwrap();
        assert_eq!(release.tag_name, "v9.0-rc.1");
        Ok(())
    }

    #[test]
    fn checksums_validate_names_and_require_a_valid_source() {
        let digest = "ab".repeat(32);
        assert_eq!(
            parse_checksum(&digest.to_ascii_uppercase(), "launcher", true),
            Some(digest.clone())
        );
        assert_eq!(
            parse_checksum(&format!("{digest} *./launcher\n"), "launcher", false),
            Some(digest.clone())
        );
        assert!(parse_checksum(&format!("{digest}  other\n"), "launcher", true).is_none());
        assert!(parse_checksum(&digest, "launcher", false).is_none());
        assert!(parse_checksum(&format!("{digest}e  launcher"), "launcher", true).is_none());
        let update = test_update();
        let client = http::direct_test_client(Duration::from_secs(5));
        let error = update
            .download_with(
                &client,
                &mut Vec::new(),
                &DownloadProgress::default(),
                || {},
            )
            .unwrap_err();
        assert!(error.to_string().contains("No valid SHA-256"));
        assert!(checked_url("http://example.com/binary", true).is_err());
        assert!(checked_url("http://localhost/binary", false).is_err());
        assert!(checked_url("http://localhost/binary", true).is_ok());
    }

    #[test]
    fn loopback_download_rejects_digest_mismatch_and_midstream_cancellation() -> Result<()> {
        let (base, worker) = mock_server(|_| {
            vec![
                response("/binary", b"corrupted"),
                response("/binary", b"cancel me"),
                response("/binary", b"verified!"),
            ]
        })?;
        let client = http::direct_test_client(Duration::from_secs(5));
        let mut update = test_update();
        update.asset.browser_download_url = format!("{base}/binary");
        update.asset.size = 9;
        update.asset.digest = Some(format!("sha256:{:x}", Sha256::digest(b"verified!")));
        let error = update
            .download_with(
                &client,
                &mut Vec::new(),
                &DownloadProgress::default(),
                || {},
            )
            .unwrap_err();
        assert!(error.to_string().contains("checksum does not match"));
        let progress = DownloadProgress::default();
        let error = update
            .download_with(&client, &mut Vec::new(), &progress, || {
                if progress.bytes.load(Ordering::Relaxed) > 0 {
                    progress.cancel.store(true, Ordering::Relaxed);
                }
            })
            .unwrap_err();
        assert!(error.to_string().contains("cancelled"));
        let mut binary = Vec::new();
        update.download_with(&client, &mut binary, &DownloadProgress::default(), || {})?;
        assert_eq!(binary, b"verified!");
        worker.join().unwrap()?;
        Ok(())
    }
}
