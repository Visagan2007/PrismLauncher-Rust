use std::io::{Seek, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use reqwest::{Url, blocking::Client, redirect::Policy};
use semver::Version;
use serde::Deserialize;

use crate::build_config::{APP_VERSION, endpoints};
use crate::system::http::{self, DigestKind, ExpectedHash};
use crate::system::progress::{TaskProgress, truncate_url_human_friendly};
use crate::system::self_update::{self, UpdateArtifact};

const PAGE_SIZE: usize = 30;
const MAX_PAGES: usize = 10;
const MAX_RELEASE_PAGE: u64 = 8 * 1024 * 1024;
const MAX_CHECKSUM: u64 = 64 * 1024;
const MAX_BINARY: u64 = 256 * 1024 * 1024;
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(30);

type LauncherVersion = Version;

pub(crate) fn parse_version(tag: &str) -> Option<LauncherVersion> {
    let tag = tag.strip_prefix(['v', 'V']).unwrap_or(tag);
    let core_end = tag.find(['-', '+']).unwrap_or(tag.len());
    let (core, suffix) = tag.split_at(core_end);
    if core.bytes().filter(|&byte| byte == b'.').count() == 1 {
        return Version::parse(&format!("{core}.0{suffix}")).ok();
    }
    Version::parse(tag).ok()
}

#[derive(Debug, Clone, Deserialize)]
struct Release {
    tag_name: String,
    name: Option<String>,
    body: Option<String>,
    html_url: String,
    draft: bool,
    prerelease: bool,
    published_at: Option<String>,
    created_at: Option<String>,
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
    pub(crate) name: String,
    pub(crate) timestamp: String,
    pub body: String,
    pub releases_url: Url,
    asset: Asset,
    checksum: Option<Asset>,
    delta: Option<Asset>,
    allow_loopback: bool,
    pub(crate) artifact: UpdateArtifact,
    pub(crate) choices: Vec<AvailableUpdate>,
    pub(crate) selection_mode: bool,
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
                    && !["-setup", "-portable", "-installer", "-bundle"].iter().any(|suffix| stem.ends_with(suffix))
                    && stem.match_indices(&token).any(|(index, _)| {
                        let (prefix, suffix) = (&stem[..index], &stem[index + token.len()..]);
                        (prefix.is_empty() || prefix.ends_with(['-', '_', '.']))
                            && (suffix.is_empty() || suffix.starts_with(['-', '_', '.']))
                    })
            })
        })
}

fn select_install_asset<'a>(
    assets: &'a [Asset],
    os: &str,
    arch: &str,
    kind: UpdateArtifact,
    version: &LauncherVersion,
) -> Option<&'a Asset> {
    if !matches!(arch, "x86_64" | "aarch64") {
        return None;
    }
    if os == "linux" && kind == UpdateArtifact::AppImage {
        let versioned = format!("PrismLauncher-Rust-{version}-{arch}.AppImage");
        if let Some(asset) = assets.iter().find(|asset| asset.name == versioned) {
            return Some(asset);
        }
    }
    let suffix = match (os, kind) {
        (_, UpdateArtifact::Executable) => return select_asset(assets, os, arch),
        ("macos", UpdateArtifact::MacBundle) => "-bundle.zip",
        ("linux", UpdateArtifact::AppImage) => ".AppImage",
        ("linux", UpdateArtifact::LinuxPortable) => "-portable.tar.gz",
        ("windows", UpdateArtifact::WindowsPortable) => "-portable.zip",
        ("windows", UpdateArtifact::WindowsInstaller) => "-setup.exe",
        _ => return None,
    };
    let name = format!("PrismLauncher-Rust-{os}-{arch}{suffix}");
    assets.iter().find(|asset| asset.name == name)
}

fn select_release(
    releases: Vec<Release>,
    os: &str,
    arch: &str,
    current: &LauncherVersion,
    allow_prereleases: bool,
    skipped_tags: &[String],
    artifact: UpdateArtifact,
) -> Option<(Release, LauncherVersion)> {
    releases
        .into_iter()
        .filter_map(|release| {
            let version = parse_version(&release.tag_name)?;
            if release.draft
                || (!allow_prereleases && (release.prerelease || !version.pre.is_empty()))
                || skipped_tags.contains(&release.tag_name)
                || !version.cmp_precedence(current).is_gt()
                || select_install_asset(&release.assets, os, arch, artifact, &version).is_none()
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
    check_cancellable(allow_prereleases, skipped_tags, &AtomicBool::new(false))
}

pub(crate) fn check_cancellable(
    allow_prereleases: bool,
    skipped_tags: &[String],
    cancelled: &AtomicBool,
) -> Result<Option<AvailableUpdate>> {
    check_mode(allow_prereleases, skipped_tags, cancelled, false)
}

pub(crate) fn choose_version_cancellable(allow_prereleases: bool, cancelled: &AtomicBool) -> Result<Option<AvailableUpdate>> {
    check_mode(allow_prereleases, &[], cancelled, true)
}

fn check_mode(
    allow_prereleases: bool, skipped_tags: &[String], cancelled: &AtomicBool, selection_mode: bool,
) -> Result<Option<AvailableUpdate>> {
    ensure!(!cancelled.load(Ordering::Relaxed), "Update check cancelled");
    check_endpoint(endpoints::updater_releases_api()?, allow_prereleases, skipped_tags, cancelled, selection_mode)
}

pub(crate) fn release_catalog(repository: Option<&str>, allow_prereleases: bool, cancelled: &AtomicBool) -> Result<Vec<AvailableUpdate>> {
    let endpoint = match repository {
        Some(repository) => endpoints::releases_api_for_repo(repository)?,
        None => endpoints::updater_releases_api()?,
    };
    let Some(mut update) = check_endpoint(endpoint, allow_prereleases, &[], cancelled, true)? else {
        return Ok(Vec::new());
    };
    let mut releases = std::mem::take(&mut update.choices);
    releases.push(update);
    releases.sort_by(|left, right| right.version.cmp_precedence(&left.version));
    Ok(releases)
}

fn check_endpoint(
    endpoint: String, allow_prereleases: bool, skipped_tags: &[String], cancelled: &AtomicBool, selection_mode: bool,
) -> Result<Option<AvailableUpdate>> {
    ensure!(!cancelled.load(Ordering::Relaxed), "Update check cancelled");
    let allow_loopback = cfg!(test)
        || (std::env::var("PRISM_UPDATER_RELEASES_API_URL").is_ok()
            && Url::parse(&endpoint).is_ok_and(|url| loopback_http(&url)));
    let endpoint = checked_url(&endpoint, allow_loopback)?;
    let client = if loopback_http(&endpoint) {
        let builder = http::client_builder(http::configured_timeout())?;
        #[cfg(test)]
        let builder = builder.no_proxy();
        builder.redirect(loopback_policy()).build()?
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
        cancelled,
        selection_mode,
    )
}

#[allow(clippy::too_many_arguments)]
fn check_releases(
    client: &Client,
    endpoint: Url,
    allow_loopback: bool,
    allow_prereleases: bool,
    skipped_tags: &[String],
    os: &str,
    arch: &str,
    cancelled: &AtomicBool,
    selection_mode: bool,
) -> Result<Option<AvailableUpdate>> {
    let current = parse_version(APP_VERSION).expect("Cargo package version is SemVer");
    let mut releases = Vec::new();
    for page in 1..=MAX_PAGES {
        ensure!(!cancelled.load(Ordering::Relaxed), "Update check cancelled");
        let response = client
            .get(endpoint.clone())
            .query(&[("per_page", PAGE_SIZE), ("page", page)])
            .header("Accept", "application/vnd.github+json")
            .header("X-GitHub-Api-Version", "2022-11-28")
            .send()
            .context("Request GitHub releases")?
            .error_for_status()
            .context("GitHub releases request failed")?;
        ensure!(!cancelled.load(Ordering::Relaxed), "Update check cancelled");
        ensure!(
            allowed_url(response.url(), allow_loopback),
            "Invalid updater response URL"
        );
        let body = http::read_limited_bytes(response, MAX_RELEASE_PAGE, Some(cancelled))?;
        let entries: Vec<Release> =
            serde_json::from_slice(&body).context("Read GitHub releases")?;
        let last_page = entries.len() < PAGE_SIZE;
        releases.extend(entries);
        if last_page {
            break;
        }
    }
    ensure!(!cancelled.load(Ordering::Relaxed), "Update check cancelled");
    let artifact = self_update::current_artifact();
    let selected = select_release(
        releases.clone(),
        os,
        arch,
        &current,
        allow_prereleases,
        skipped_tags,
        artifact,
    );
    let compatible = |release: &Release| {
        !release.draft
            && parse_version(&release.tag_name).is_some_and(|version| {
                (allow_prereleases || (!release.prerelease && version.pre.is_empty()))
                    && select_install_asset(&release.assets, os, arch, artifact, &version).is_some()
            })
    };
    let selected = selected.or_else(|| {
        if selection_mode {
            releases.iter().filter(|release| compatible(release)).filter_map(|release| Some((release.clone(), parse_version(&release.tag_name)?)))
                .max_by(|(_, left), (_, right)| left.cmp_precedence(right))
        } else { None }
    });
    let Some((release, version)) = selected else {
        return Ok(None);
    };
    let selected_tag = release.tag_name.clone();
    let mut update = make_update(release, version, os, arch, artifact, allow_loopback, selection_mode)?;
    update.choices = releases.into_iter().filter(|release| release.tag_name != selected_tag && compatible(release))
        .filter_map(|release| {
            let version = parse_version(&release.tag_name)?;
            make_update(release, version, os, arch, artifact, allow_loopback, selection_mode).ok()
        }).collect();
    update.choices.sort_by(|left, right| right.version.cmp_precedence(&left.version));
    Ok(Some(update))
}

fn make_update(release: Release, version: LauncherVersion, os: &str, arch: &str, artifact: UpdateArtifact, allow_loopback: bool, selection_mode: bool) -> Result<AvailableUpdate> {
    let asset = select_install_asset(&release.assets, os, arch, artifact, &version).expect("release has a matching asset");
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
    let delta = (artifact == UpdateArtifact::AppImage)
        .then(|| release.assets.iter().find(|file| file.name == format!("{}.zsync", asset.name)).cloned())
        .flatten();
    Ok(AvailableUpdate {
        name: release.name.filter(|name| !name.is_empty()).unwrap_or_else(|| release.tag_name.clone()),
        timestamp: release.published_at.or(release.created_at).unwrap_or_default(),
        tag: release.tag_name,
        version,
        body: release.body.unwrap_or_default(),
        releases_url: checked_url(&release.html_url, allow_loopback)?,
        asset: asset.clone(),
        checksum,
        delta,
        allow_loopback,
        artifact,
        choices: Vec::new(),
        selection_mode,
    })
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

#[cfg(test)]
#[derive(Default)]
pub(crate) struct DownloadProgress {
    pub bytes: std::sync::atomic::AtomicU64,
    pub total: std::sync::atomic::AtomicU64,
    pub cancel: AtomicBool,
}

struct ProgressWriter<'a, W: Write, F: FnMut(u64, u64)> {
    inner: &'a mut W,
    written: u64,
    total: u64,
    on_progress: F,
}

impl<W: Write, F: FnMut(u64, u64)> Write for ProgressWriter<'_, W, F> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let n = self.inner.write(buf)?;
        self.written += n as u64;
        (self.on_progress)(self.written, self.total);
        Ok(n)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

fn is_download_cancelled(cancel: &AtomicBool, progress: Option<&Arc<TaskProgress>>) -> bool {
    cancel.load(Ordering::Relaxed) || progress.is_some_and(|p| p.is_cancelled())
}

impl AvailableUpdate {
    pub(crate) fn asset_name(&self) -> &str {
        &self.asset.name
    }

    pub(crate) fn select_choice(&mut self, index: usize) {
        if index >= self.choices.len() { return; }
        let next = self.choices.remove(index);
        let mut previous = std::mem::replace(self, next);
        self.choices = std::mem::take(&mut previous.choices);
        self.choices.push(previous);
        self.choices.sort_by(|left, right| right.version.cmp_precedence(&left.version));
    }
    #[cfg(test)]
    pub(crate) fn set_test_download(&mut self, url: String, size: u64, sha256_hex: String) {
        self.asset.browser_download_url = url;
        self.asset.size = size;
        self.asset.digest = Some(format!("sha256:{sha256_hex}"));
    }

    pub(crate) fn download_with_progress(
        &self,
        file: &mut impl Write,
        progress: Option<&Arc<TaskProgress>>,
        cancel: &AtomicBool,
        on_progress: impl FnMut(u64, u64),
    ) -> Result<()> {
        let mut builder = http::client_builder(DOWNLOAD_TIMEOUT.max(http::configured_timeout()))?;
        #[cfg(test)]
        if self.allow_loopback {
            builder = builder.no_proxy();
        }
        builder = if self.allow_loopback {
            builder.redirect(loopback_policy())
        } else {
            builder.https_only(true)
        };
        self.download_with_client(&builder.build()?, file, progress, cancel, on_progress)
    }

    #[cfg(test)]
    fn download_with(
        &self,
        client: &Client,
        file: &mut impl Write,
        progress: &DownloadProgress,
        wake: impl Fn(),
    ) -> Result<()> {
        self.download_with_client(client, file, None, &progress.cancel, |bytes, total| {
            progress.total.store(total, Ordering::Relaxed);
            progress.bytes.store(bytes, Ordering::Relaxed);
            wake();
        })
    }

    fn download_with_client(
        &self,
        client: &Client,
        file: &mut impl Write,
        progress: Option<&Arc<TaskProgress>>,
        cancel: &AtomicBool,
        mut on_progress: impl FnMut(u64, u64),
    ) -> Result<()> {
        ensure!(
            self.asset.size <= MAX_BINARY,
            "Update exceeds the 256 MiB size limit"
        );
        ensure!(!is_download_cancelled(cancel, progress), "Update cancelled");
        let expected = self.expected_checksum_with_progress(client, cancel, progress)?;
        ensure!(!is_download_cancelled(cancel, progress), "Update cancelled");
        if self.artifact == UpdateArtifact::AppImage
            && let (Some(delta), Some(seed)) = (&self.delta, self_update::appimage_seed())
        {
            match self.download_delta(client, delta, &seed, &expected, progress, cancel, &mut on_progress) {
                Ok(mut reconstructed) => {
                    std::io::copy(&mut reconstructed, file)?;
                    return Ok(());
                }
                Err(error) => {
                    ensure!(!is_download_cancelled(cancel, progress), "Update cancelled");
                    log::warn!("AppImage delta unavailable, downloading the full image: {error:#}");
                    if let Some(progress) = progress { progress.set_status("Downloading complete AppImage..."); }
                }
            }
        }
        let url = checked_url(&self.asset.browser_download_url, self.allow_loopback)?;
        let step = progress.map(|p| {
            p.begin_step(format!(
                "Requesting {}",
                truncate_url_human_friendly(&url, 80, true)
            ))
        });
        let response = match client
            .get(url)
            .send()
            .and_then(|resp| resp.error_for_status())
        {
            Ok(resp) => resp,
            Err(err) => {
                if let Some(step) = step {
                    step.finish_err();
                }
                if is_download_cancelled(cancel, progress) {
                    anyhow::bail!("Update cancelled");
                }
                return Err(err.into());
            }
        };
        let length = response.content_length();
        if length.unwrap_or(0) > MAX_BINARY {
            if let Some(step) = step {
                step.finish_err();
            }
            anyhow::bail!("Update exceeds the 256 MiB size limit");
        }
        let total = length.unwrap_or(self.asset.size);
        if self.asset.size != 0 && length.is_some_and(|size| size != self.asset.size) {
            if let Some(step) = step {
                step.finish_err();
            }
            anyhow::bail!("Update response length differs from the release asset size");
        }
        on_progress(0, total);
        let expected_size = (self.asset.size > 0).then_some(self.asset.size).or(length);
        let mut writer = ProgressWriter {
            inner: file,
            written: 0,
            total,
            on_progress,
        };
        let stream_result = http::stream_to_writer(
            response,
            &mut writer,
            MAX_BINARY,
            expected_size,
            Some(ExpectedHash {
                kind: DigestKind::Sha256,
                hex: &expected,
            }),
            Some(cancel),
            step.as_ref(),
        );
        match stream_result {
            Ok(_) => {
                if let Some(step) = step {
                    step.finish_ok();
                }
                Ok(())
            }
            Err(err) => {
                if let Some(step) = step {
                    step.finish_err();
                }
                if is_download_cancelled(cancel, progress) {
                    anyhow::bail!("Update cancelled");
                }
                let msg = err.to_string();
                if msg.starts_with("Checksum mismatch:") {
                    anyhow::bail!("Update SHA-256 checksum does not match");
                }
                if msg.contains("size limit") {
                    anyhow::bail!("Update exceeds the 256 MiB size limit");
                }
                if msg.contains("Downloaded size mismatch") {
                    anyhow::bail!("Update download is incomplete");
                }
                Err(err)
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn download_delta(
        &self, client: &Client, delta: &Asset, seed: &std::path::Path, expected: &str,
        progress: Option<&Arc<TaskProgress>>, cancel: &AtomicBool,
        on_progress: &mut impl FnMut(u64, u64),
    ) -> Result<std::fs::File> {
        use sha2::{Digest, Sha256};
        const MAX_DESCRIPTOR: u64 = 16 * 1024 * 1024;
        ensure!(delta.size <= MAX_DESCRIPTOR, "Zsync descriptor exceeds its size limit");
        let response = client.get(checked_url(&delta.browser_download_url, self.allow_loopback)?).send()?.error_for_status()?;
        let data = http::read_limited_bytes(response, MAX_DESCRIPTOR, Some(cancel))?;
        ensure!(delta.size == 0 || delta.size == data.len() as u64, "Zsync descriptor length mismatch");
        if let Some(digest) = delta.digest.as_deref() {
            let digest = digest.strip_prefix("sha256:").context("Invalid zsync descriptor digest")?;
            ensure!(format!("{:x}", Sha256::digest(&data)).eq_ignore_ascii_case(digest), "Zsync descriptor checksum mismatch");
        }
        let descriptor = super::zsync::Descriptor::parse(&data, &self.asset.name, self.asset.size)?;
        let url = checked_url(&self.asset.browser_download_url, self.allow_loopback)?;
        let mut source = std::fs::File::open(seed)?;
        let mut reconstructed = tempfile::tempfile()?;
        if let Some(progress) = progress { progress.set_status("Applying AppImage delta..."); }
        let reused = descriptor.reconstruct(
            &mut source,
            &mut reconstructed,
            |start, end| {
                let response = client.get(url.clone())
                    .header(reqwest::header::RANGE, format!("bytes={start}-{end}"))
                    .header(reqwest::header::ACCEPT_ENCODING, "identity")
                    .send()?;
                ensure!(response.status() == reqwest::StatusCode::PARTIAL_CONTENT, "Server did not honor AppImage range");
                let expected_range = format!("bytes {start}-{end}/{}", descriptor.length);
                ensure!(response.headers().get(reqwest::header::CONTENT_RANGE).and_then(|value| value.to_str().ok()) == Some(expected_range.as_str()), "Invalid AppImage Content-Range");
                http::read_limited_bytes(response, end - start + 1, Some(cancel))
            },
            || is_download_cancelled(cancel, progress),
            on_progress,
        )?;
        reconstructed.rewind()?;
        let mut digest = Sha256::new();
        std::io::copy(&mut reconstructed, &mut digest)?;
        ensure!(format!("{:x}", digest.finalize()).eq_ignore_ascii_case(expected), "Reconstructed AppImage SHA-256 mismatch");
        ensure!(!is_download_cancelled(cancel, progress), "Update cancelled");
        reconstructed.rewind()?;
        log::info!("Reused {reused} bytes of the installed AppImage");
        Ok(reconstructed)
    }

    fn expected_checksum_with_progress(
        &self,
        client: &Client,
        cancel: &AtomicBool,
        progress: Option<&Arc<TaskProgress>>,
    ) -> Result<String> {
        if let Some(checksum) = &self.checksum {
            ensure!(!is_download_cancelled(cancel, progress), "Update cancelled");
            let url = checked_url(&checksum.browser_download_url, self.allow_loopback)?;
            let response = client.get(url).send()?.error_for_status()?;
            let body = http::read_limited_bytes(response, MAX_CHECKSUM, Some(cancel))?;
            ensure!(!is_download_cancelled(cancel, progress), "Update cancelled");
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
        name: "Launcher 99.2.0".into(),
        timestamp: String::new(),
        body: "A fix for [launcher startup](https://example.com/).".into(),
        releases_url: Url::parse("https://example.com/releases").unwrap(),
        asset: Asset {
            name: "PrismLauncher-Rust-windows-x86_64.exe".into(),
            size: 0,
            browser_download_url: "https://example.com/launcher.exe".into(),
            digest: None,
        },
        checksum: None,
        delta: None,
        allow_loopback: true,
        artifact: UpdateArtifact::Executable,
        choices: Vec::new(),
        selection_mode: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};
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

    #[test]
    fn mac_bundle_update_never_chooses_standalone_or_disk_image() {
        let version = Version::new(1, 2, 3);
        for arch in ["x86_64", "aarch64"] {
            let raw = format!("PrismLauncher-Rust-macos-{arch}");
            let bundle = format!("{raw}-bundle.zip");
            let assets = [asset(&raw), asset(&format!("{raw}-bundle.dmg")), asset(&bundle)];
            assert_eq!(select_install_asset(&assets, "macos", arch, UpdateArtifact::MacBundle, &version).unwrap().name, bundle);
            assert_eq!(select_install_asset(&assets, "macos", arch, UpdateArtifact::Executable, &version).unwrap().name, raw);
            assert!(select_install_asset(&assets[..2], "macos", arch, UpdateArtifact::MacBundle, &version).is_none());
        }
    }

    #[test]
    fn appimage_update_prefers_the_matching_version_and_supports_legacy_names() {
        let version = Version::parse("1.2.3-rc.1+build.2").unwrap();
        for (arch, other_arch) in [("x86_64", "aarch64"), ("aarch64", "x86_64")] {
            let legacy = format!("PrismLauncher-Rust-linux-{arch}.AppImage");
            let versioned = format!("PrismLauncher-Rust-{version}-{arch}.AppImage");
            let unrelated = [
                asset(&format!("PrismLauncher-Rust-1.2.4-{arch}.AppImage")),
                asset(&format!("PrismLauncher-Rust-{version}-{other_arch}.AppImage")),
                asset(&format!("{versioned}.zsync")),
            ];
            assert!(
                select_install_asset(&unrelated, "linux", arch, UpdateArtifact::AppImage, &version)
                    .is_none()
            );
            let mut assets = unrelated.to_vec();
            assets.push(asset(&legacy));
            assert_eq!(
                select_install_asset(&assets, "linux", arch, UpdateArtifact::AppImage, &version)
                    .unwrap().name,
                legacy
            );
            assets.push(asset(&versioned));
            assert_eq!(
                select_install_asset(&assets, "linux", arch, UpdateArtifact::AppImage, &version)
                    .unwrap()
                    .name,
                versioned
            );
            let descriptor = format!("{versioned}.zsync");
            assets.push(asset(&format!("{legacy}.zsync")));
            let release = Release {
                tag_name: format!("v{version}"),
                name: None,
                body: None,
                html_url: "https://example.com/releases".into(),
                draft: false,
                prerelease: true,
                published_at: None,
                created_at: None,
                assets,
            };
            let update = make_update(release, version.clone(), "linux", arch, UpdateArtifact::AppImage, false, false).unwrap();
            assert_eq!(update.asset.name, versioned);
            assert_eq!(update.delta.unwrap().name, descriptor);
        }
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
                    assert!(headers.contains(crate::build_config::user_agent()));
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
            &AtomicBool::new(false),
            false,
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
    fn loopback_release_with_asset_digest_needs_no_checksum_file() -> Result<()> {
        const BINARY: &[u8] = b"\x7fELFabc";
        let (base, worker) = mock_server(|base| {
            let mut release = release_json(base, "v20.2.0", false, false);
            let assets = release["assets"].as_array_mut().unwrap();
            assets.truncate(1);
            assets[0]["digest"] = format!("sha256:{:x}", Sha256::digest(BINARY)).into();
            vec![
                response(
                    "/releases?per_page=30&page=1",
                    serde_json::to_vec(&[release]).unwrap(),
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
            &[],
            "linux",
            "x86_64",
            &AtomicBool::new(false),
            false,
        )?
        .context("Missing compatible release")?;
        let mut downloaded = Vec::new();
        update.download_with(&client, &mut downloaded, &DownloadProgress::default(), || {})?;
        assert_eq!(downloaded, BINARY);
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
                &["v8.0".into()],
                UpdateArtifact::Executable
            )
            .is_none()
        );
        let (release, _) =
            select_release(releases(), "linux", "x86_64", &current, false, &[], UpdateArtifact::Executable).unwrap();
        assert_eq!(release.tag_name, "v8.0");
        let (release, _) =
            select_release(releases(), "linux", "x86_64", &current, true, &[], UpdateArtifact::Executable).unwrap();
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

    #[test]
    fn download_with_progress_streams_telemetry_verifies_sha256_and_aborts_on_task_progress()
    -> Result<()> {
        use crate::system::progress::{TaskProgress, TaskStepState};

        let chunk1 = vec![b'A'; 20 * 1024];
        let chunk2 = vec![b'B'; 20 * 1024];
        let mut full_payload = Vec::with_capacity(chunk1.len() + chunk2.len());
        full_payload.extend_from_slice(&chunk1);
        full_payload.extend_from_slice(&chunk2);
        let expected_sha = format!("{:x}", Sha256::digest(&full_payload));

        let listener = TcpListener::bind("127.0.0.1:0")?;
        let base = format!("http://{}", listener.local_addr()?);
        let total_len = full_payload.len();
        let (abort_chunk_sent_tx, abort_chunk_sent_rx) = std::sync::mpsc::channel::<()>();
        let (abort_release_tx, abort_release_rx) = std::sync::mpsc::channel::<()>();

        let c1 = chunk1.clone();
        let c2 = chunk2.clone();
        let server = thread::spawn(move || -> Result<()> {
            // 1. Paced valid download with Content-Length + two chunks separated by sleep
            for req_idx in 0..3 {
                let (mut stream, _) = listener.accept()?;
                stream.set_read_timeout(Some(Duration::from_secs(5)))?;
                let mut reader = BufReader::new(stream.try_clone()?);
                let mut headers = String::new();
                while reader.read_line(&mut headers)? != 0 && !headers.ends_with("\r\n\r\n") {}
                if req_idx == 0 {
                    write!(
                        stream,
                        "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {total_len}\r\n\r\n"
                    )?;
                    stream.write_all(&c1)?;
                    stream.flush()?;
                    thread::sleep(Duration::from_millis(30));
                    stream.write_all(&c2)?;
                    stream.flush()?;
                } else if req_idx == 1 {
                    // Bad SHA-256 payload
                    let bad = vec![b'X'; total_len];
                    write!(
                        stream,
                        "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {total_len}\r\n\r\n"
                    )?;
                    stream.write_all(&bad)?;
                    stream.flush()?;
                } else {
                    // Abort mid-stream: send first chunk, notify, then wait for test abort before second chunk
                    write!(
                        stream,
                        "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {total_len}\r\n\r\n"
                    )?;
                    stream.write_all(&c1)?;
                    stream.flush()?;
                    let _ = abort_chunk_sent_tx.send(());
                    let _ = abort_release_rx.recv_timeout(Duration::from_secs(3));
                    let _ = stream.write_all(&c2);
                    let _ = stream.flush();
                }
            }
            Ok(())
        });

        let mut update = test_update();
        update.asset.browser_download_url = format!("{base}/downloads/v99/PrismLauncher-Rust.exe");
        update.asset.size = total_len as u64;
        update.asset.digest = Some(format!("sha256:{expected_sha}"));

        // 1. Streaming success with TaskProgress telemetry & SHA-256 verification
        let progress = TaskProgress::noop();
        let cancel = AtomicBool::new(false);
        let mut out = Vec::new();
        let mut callback_updates = Vec::new();
        update.download_with_progress(&mut out, Some(&progress), &cancel, |bytes, total| {
            callback_updates.push((bytes, total));
        })?;
        assert_eq!(out, full_payload);
        assert!(callback_updates.iter().any(|&(b, t)| b > 0 && t == total_len as u64));
        let snap = progress.snapshot();
        assert!(
            snap.status.starts_with("Requesting http://"),
            "unexpected status {:?}",
            snap.status
        );
        assert_eq!(snap.current, total_len as u64);
        assert_eq!(snap.total, Some(total_len as u64));
        assert!(
            snap.details.contains(" /s ("),
            "expected speed/ETA telemetry in details, got {:?}",
            snap.details
        );
        assert_eq!(snap.steps.len(), 1);
        assert_eq!(snap.steps[0].state, TaskStepState::Succeeded);

        // 2. Digest mismatch marks step Failed and returns checksum mismatch error
        let bad_progress = TaskProgress::noop();
        let err = update
            .download_with_progress(&mut Vec::new(), Some(&bad_progress), &cancel, |_, _| {})
            .unwrap_err();
        assert!(err.to_string().contains("checksum does not match"));
        assert_eq!(bad_progress.snapshot().steps[0].state, TaskStepState::Failed);

        // 3. Mid-stream abort via TaskProgress::abort() even when separate `cancel` AtomicBool stays false
        let abort_progress = TaskProgress::noop();
        let abort_prog_clone = std::sync::Arc::clone(&abort_progress);
        let update_abort = update.clone();
        let handle = thread::spawn(move || {
            let separate_cancel = AtomicBool::new(false);
            update_abort.download_with_progress(
                &mut Vec::new(),
                Some(&abort_prog_clone),
                &separate_cancel,
                |_, _| {},
            )
        });
        abort_chunk_sent_rx
            .recv_timeout(Duration::from_secs(3))
            .context("timed out waiting for first chunk")?;
        abort_progress.abort();
        let _ = abort_release_tx.send(());
        let abort_err = handle.join().unwrap().unwrap_err();
        assert!(
            abort_err.to_string().to_ascii_lowercase().contains("cancel"),
            "expected cancellation error, got {abort_err:#}"
        );
        assert_eq!(abort_progress.snapshot().steps[0].state, TaskStepState::Failed);

        server.join().unwrap()?;
        Ok(())
    }

    #[test]
    fn check_cancellable_stops_when_cancelled() -> Result<()> {
        let cancelled = AtomicBool::new(true);
        let err = check_cancellable(false, &[], &cancelled).unwrap_err();
        assert!(
            err.to_string().to_ascii_lowercase().contains("cancel"),
            "unexpected error: {err:#}"
        );
        Ok(())
    }
}
