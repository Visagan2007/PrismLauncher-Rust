use anyhow::{Context, Result, bail, ensure};
use reqwest::{StatusCode, Url, redirect};
use std::ffi::OsString;
use std::io::{Seek, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use tempfile::NamedTempFile;

use crate::system::http;
use crate::system::progress::{TaskProgress, truncate_url_human_friendly};

#[derive(Clone)]
pub(crate) enum ArchiveInput {
    Local(PathBuf),
    Remote(Url),
    Modrinth(String),
    CurseForge { project_id: u32, file_id: u32 },
}

impl ArchiveInput {
    pub(crate) fn parse(input: OsString) -> Result<Self> {
        Self::parse_with_directory(input, None)
    }

    pub(crate) fn parse_from(input: OsString, directory: &Path) -> Result<Self> {
        Self::parse_with_directory(input, Some(directory))
    }

    fn parse_with_directory(input: OsString, directory: Option<&Path>) -> Result<Self> {
        ensure!(!input.is_empty(), "Enter an archive path or URL");
        let local = if let Some(directory) = directory {
            directory.join(&input)
        } else {
            PathBuf::from(&input)
        };
        let Some(text) = input.to_str() else {
            return Ok(Self::Local(local));
        };
        let text = text.trim();
        ensure!(!text.is_empty(), "Enter an archive path or URL");
        let Some((scheme, _)) = text.split_once(':') else {
            return Ok(Self::Local(local));
        };
        if !is_url_scheme(scheme) || scheme.len() == 1 || local.exists() {
            // Drive-qualified paths such as C:\packs\example.zip are local paths.
            return Ok(Self::Local(local));
        }

        let mut url = parse_url(text)?;
        if url.scheme() == "file" {
            return Ok(Self::Local(
                url.to_file_path()
                    .map_err(|_| anyhow::anyhow!("Invalid local archive URL"))?,
            ));
        }
        if is_http_url(&url) {
            if url.query() == Some("client=y") && url.fragment().is_none() {
                url.set_query(None);
                url.path_segments_mut()
                    .map_err(|_| anyhow::anyhow!("Invalid archive download path"))?
                    .pop_if_empty()
                    .push("file");
            }
            url.set_fragment(None);
            return Ok(Self::Remote(url));
        }
        match url.scheme() {
            "modrinth" => parse_modrinth_link(&url),
            "curseforge" => parse_curseforge_link(&url),
            scheme if scheme == "prismlauncher" || scheme == env!("CARGO_PKG_NAME") => {
                if host_is(&url, "install") {
                    let platform = query_value(&url, "platform")?;
                    ensure!(
                        platform
                            .is_some_and(|platform| platform.eq_ignore_ascii_case("curseforge")),
                        "Unsupported mod distribution platform in install link"
                    );
                    parse_curseforge_link(&url)
                } else {
                    parse_prism_import_link(&url)
                }
            }
            _ => bail!("Unsupported archive URL scheme"),
        }
    }

    pub(crate) fn suggested_name(&self) -> String {
        match self {
            Self::Local(path) => name_from_path(path),
            Self::Remote(url) => url
                .path_segments()
                .and_then(|mut parts| parts.next_back())
                .and_then(|filename| percent_decode(filename).ok())
                .map_or_else(
                    || "Imported Instance".to_owned(),
                    |name| name_from_path(Path::new(&name)),
                ),
            Self::Modrinth(slug) => slug.clone(),
            Self::CurseForge { project_id, .. } => format!("CurseForge {project_id}"),
        }
    }
}

fn name_from_path(path: &Path) -> String {
    path.file_stem()
        .map(|name| name.to_string_lossy())
        .filter(|name| !name.trim().is_empty() && !name.chars().any(char::is_control))
        .map_or_else(|| "Imported Instance".to_owned(), |name| name.into_owned())
}

fn is_url_scheme(scheme: &str) -> bool {
    let mut bytes = scheme.bytes();
    bytes
        .next()
        .is_some_and(|first| first.is_ascii_alphabetic())
        && bytes.all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'-' | b'.'))
}

fn parse_url(text: &str) -> Result<Url> {
    ensure!(!text.chars().any(char::is_control), "Invalid archive URL");
    let url = Url::parse(text).context("Invalid archive URL")?;
    let authority_uses_userinfo = text.split_once(':').is_some_and(|(_, rest)| {
        rest.strip_prefix("//")
            .and_then(|authority| authority.split(['/', '\\', '?', '#']).next())
            .is_some_and(|authority| authority.contains('@'))
    });
    ensure!(
        has_no_userinfo(&url) && !authority_uses_userinfo,
        "Archive URLs cannot contain credentials"
    );
    Ok(url)
}

fn has_no_userinfo(url: &Url) -> bool {
    url.username().is_empty() && url.password().is_none()
}

fn is_http_url(url: &Url) -> bool {
    matches!(url.scheme(), "http" | "https") && url.host_str().is_some() && has_no_userinfo(url)
}

fn host_is(url: &Url, expected: &str) -> bool {
    url.host_str()
        .is_some_and(|host| host.eq_ignore_ascii_case(expected))
}

fn parse_modrinth_link(url: &Url) -> Result<ArchiveInput> {
    let path = percent_decode(url.path())?;
    let mut segments = path.split('/').filter(|segment| !segment.is_empty());
    let first = segments.next().map(str::trim);
    if host_is(url, "modpack")
        && segments.next().is_none()
        && let Some(slug) =
            first.filter(|slug| !slug.is_empty() && !slug.chars().any(char::is_control))
    {
        return Ok(ArchiveInput::Modrinth(slug.to_owned()));
    }
    bail!("Unsupported Modrinth link. Use a modrinth://modpack/ link with one pack ID or slug.");
}

fn parse_curseforge_link(url: &Url) -> Result<ArchiveInput> {
    ensure!(
        host_is(url, "install"),
        "Unsupported CurseForge link. Use a curseforge://install link."
    );
    let id = |key| -> Result<u32> {
        let raw = query_value(url, key)?
            .with_context(|| format!("CurseForge install link is missing {key}"))?;
        raw.parse::<u32>()
            .ok()
            .filter(|id| *id > 0 && raw.bytes().all(|byte| byte.is_ascii_digit()))
            .with_context(|| format!("CurseForge install link has an invalid {key}"))
    };
    Ok(ArchiveInput::CurseForge {
        project_id: id("addonId")?,
        file_id: id("fileId")?,
    })
}

fn parse_prism_import_link(url: &Url) -> Result<ArchiveInput> {
    let path = url.path();
    let import_path = path
        .get(.."/import".len())
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("/import"))
        && matches!(path.as_bytes().get("/import".len()), None | Some(b'/'));
    ensure!(
        host_is(url, "import") || import_path,
        "Unsupported Prism import link"
    );
    let query_target = query_value(url, "url")?.filter(|value| !value.is_empty());
    let target = match query_target {
        Some(value) => value,
        None if import_path => percent_decode(path.get("/import/".len()..).unwrap_or(""))?,
        None => percent_decode(path.strip_prefix('/').unwrap_or(path))?,
    };
    let target = target.trim();
    ensure!(
        !target.is_empty(),
        "Invalid import link: missing 'url' parameter."
    );
    let mut target = parse_url(target)?;
    ensure!(
        is_http_url(&target),
        "Invalid import link: URL must be HTTP or HTTPS."
    );
    target.set_fragment(None);
    Ok(ArchiveInput::Remote(target))
}

fn query_value(url: &Url, name: &str) -> Result<Option<String>> {
    // QUrlQuery treats a literal '+' as data. Preserve signed or encoded nested URLs.
    for pair in url.query().unwrap_or_default().split('&') {
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        if percent_decode(key)? == name {
            return Ok(Some(percent_decode(value)?));
        }
    }
    Ok(None)
}

fn percent_decode(value: &str) -> Result<String> {
    let mut input = value.as_bytes();
    let mut decoded = Vec::with_capacity(input.len());
    while let Some((&byte, remaining)) = input.split_first() {
        if byte == b'%' {
            let [high, low, rest @ ..] = remaining else {
                bail!("Invalid percent-encoding in archive URL");
            };
            let hex = |digit| {
                char::from(digit)
                    .to_digit(16)
                    .context("Invalid percent-encoding in archive URL")
            };
            decoded.push((hex(*high)? * 16 + hex(*low)?) as u8);
            input = rest;
        } else {
            decoded.push(byte);
            input = remaining;
        }
    }
    String::from_utf8(decoded).map_err(|_| anyhow::anyhow!("Invalid UTF-8 in archive URL"))
}

struct ArchiveProgressWriter<W, F> {
    inner: W,
    written: u64,
    total: u64,
    on_progress: F,
}

impl<W: Write, F: FnMut(u64, u64)> Write for ArchiveProgressWriter<W, F> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let count = self.inner.write(buf)?;
        self.written = self.written.saturating_add(count as u64);
        (self.on_progress)(self.written, self.total);
        Ok(count)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

#[cfg(test)]
pub(crate) fn download_remote(
    url: &Url,
    cancelled: &AtomicBool,
    on_progress: impl FnMut(u64, u64),
) -> Result<NamedTempFile> {
    download_remote_with_url_filter_and_progress(url, cancelled, is_http_url, None, on_progress)
}

pub(crate) fn download_remote_with_progress(
    url: &Url,
    cancelled: &AtomicBool,
    progress: Option<&Arc<TaskProgress>>,
    on_progress: impl FnMut(u64, u64),
) -> Result<NamedTempFile> {
    download_remote_with_url_filter_and_progress(url, cancelled, is_http_url, progress, on_progress)
}

pub(crate) fn download_remote_with_url_filter_and_progress(
    url: &Url,
    cancelled: &AtomicBool,
    allow_url: fn(&Url) -> bool,
    progress: Option<&Arc<TaskProgress>>,
    on_progress: impl FnMut(u64, u64),
) -> Result<NamedTempFile> {
    download_archive(url, cancelled, allow_url, progress, on_progress).map(|download| download.file)
}

pub(crate) struct DownloadedArchive {
    pub file: NamedTempFile,
    pub filename: OsString,
}

/// Run only from the import worker. Every retry repeats the same GET and
/// constructs a fresh temporary archive, never the later installation step.
pub(crate) fn download_import_with_retry(
    url: &Url,
    cancelled: &AtomicBool,
    progress: &Arc<TaskProgress>,
) -> Result<DownloadedArchive> {
    use crate::system::progress::{FailedTransferInfo, RetryDecision};
    let mut attempt = 0u32;
    loop {
        attempt = attempt.saturating_add(1);
        let error = match download_named_remote_with_progress(url, cancelled, Some(progress)) {
            Ok(archive) => return Ok(archive),
            Err(error) => error,
        };
        if cancelled.load(Ordering::Acquire) || progress.is_cancelled()
            || !(error.is::<reqwest::Error>() || error.is::<http::TransferError>()
                || error.to_string().starts_with("Archive server returned HTTP"))
        {
            return Err(error);
        }
        let mut display = url.clone();
        display.set_query(None);
        let detail = FailedTransferInfo {
            url: http::TransferError::scrub_url(&display),
            error: format!("{error:#}"),
        };
        if progress.prompt_retry("Downloading archive", attempt, 1, vec![detail]) != RetryDecision::Retry {
            progress.abort();
            return Err(error);
        }
    }
}

pub(crate) fn download_named_remote_with_progress(
    url: &Url,
    cancelled: &AtomicBool,
    progress: Option<&Arc<TaskProgress>>,
) -> Result<DownloadedArchive> {
    download_archive(url, cancelled, is_http_url, progress, |_, _| {})
}

fn download_archive(
    url: &Url,
    cancelled: &AtomicBool,
    allow_url: fn(&Url) -> bool,
    progress: Option<&Arc<TaskProgress>>,
    mut on_progress: impl FnMut(u64, u64),
) -> Result<DownloadedArchive> {
    let check_cancelled = || {
        ensure!(
            !cancelled.load(Ordering::Relaxed) && !progress.is_some_and(|p| p.is_cancelled()),
            "Archive download cancelled"
        );
        Ok(())
    };
    check_cancelled()?;
    ensure!(allow_url(url), "Invalid HTTP or HTTPS archive URL");
    let step = progress.map(|p| {
        p.begin_step(format!(
            "Requesting {}",
            truncate_url_human_friendly(url, 80, false)
        ))
    });
    let result = (|| -> Result<DownloadedArchive> {
        let client = http::download_client_builder()?
            .referer(false)
            .redirect(redirect::Policy::custom(move |attempt| {
                if may_follow_redirect(attempt.previous(), attempt.url()) && allow_url(attempt.url()) {
                    attempt.follow()
                } else {
                    attempt.error("Archive download redirect is unsafe or exceeded the redirect limit")
                }
            }))
            .build()
            .context("Set up archive download")?;
        let response = client
            .get(url.clone())
            .send()
            .map_err(reqwest::Error::without_url)
            .context("Download archive")?;
        let status = response.status();
        ensure!(
            status.is_success() && status != StatusCode::PARTIAL_CONTENT,
            "Archive server returned HTTP {status}"
        );
        let filename = archive_filename(
            response.headers().get(reqwest::header::CONTENT_DISPOSITION)
                .and_then(|value| value.to_str().ok()),
            response.url(),
            url,
        );
        const MAX_ARCHIVE_BYTES: u64 = 256 * 1024 * 1024;
        let expected_size = response.content_length();
        ensure!(
            expected_size.is_none_or(|expected| expected <= MAX_ARCHIVE_BYTES),
            "Archive download exceeds the {MAX_ARCHIVE_BYTES}-byte size limit"
        );
        on_progress(0, expected_size.unwrap_or(0));
        let mut archive = tempfile::Builder::new()
            .prefix("prism-rust-archive-")
            .suffix(".zip")
            .tempfile()
            .context("Create temporary archive")?;
        let mut writer = ArchiveProgressWriter {
            inner: http::buffered_download_writer(&mut archive, expected_size),
            written: 0,
            total: expected_size.unwrap_or(0),
            on_progress,
        };
        let size = http::stream_to_writer(
            response,
            &mut writer,
            MAX_ARCHIVE_BYTES,
            expected_size,
            None,
            Some(cancelled),
            step.as_ref(),
        )?;
        check_cancelled()?;
        ensure!(size > 0, "Archive server returned an empty file");
        writer.flush().context("Write the temporary archive")?;
        drop(writer);
        archive
            .as_file_mut()
            .rewind()
            .context("Rewind the temporary archive")?;
        Ok(DownloadedArchive { file: archive, filename })
    })();
    match (step, &result) {
        (Some(step), Ok(_)) => step.finish_ok(),
        (Some(step), Err(_)) => step.finish_err(),
        (None, _) => {}
    }
    result
}

fn archive_filename(disposition: Option<&str>, response: &Url, original: &Url) -> OsString {
    let valid = |candidate: String| {
        let name = OsString::from(candidate);
        (crate::instances::resource_import::validate_filename(&name).is_ok()
            && Path::new(&name).extension().is_some()).then_some(name)
    };
    if let Some(disposition) = disposition {
        let mut ordinary = None;
        for parameter in disposition.split(';').skip(1) {
            let Some((key, value)) = parameter.trim().split_once('=') else { continue };
            let value = value.trim();
            if key.eq_ignore_ascii_case("filename*") {
                let mut parts = value.splitn(3, '\'');
                if parts.next().is_some_and(|charset| charset.eq_ignore_ascii_case("utf-8"))
                    && let Some(name) = parts.nth(1).and_then(|part| percent_decode(part).ok()).and_then(valid)
                {
                    return name;
                }
            } else if key.eq_ignore_ascii_case("filename") {
                ordinary = valid(value.trim_matches('"').to_owned());
            }
        }
        if let Some(ordinary) = ordinary {
            return ordinary;
        }
    }
    [response, original].into_iter().find_map(|url| {
        let segment = url.path_segments()?.next_back()?;
        valid(percent_decode(segment).ok()?)
    }).unwrap_or_else(|| OsString::from("download.zip"))
}

fn may_follow_redirect(previous: &[Url], next: &Url) -> bool {
    previous.len() < 5
        && is_http_url(next)
        && (next.scheme() == "https" || previous.iter().all(|url| url.scheme() == "http"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Read};
    use std::net::TcpListener;
    use std::thread::{self, JoinHandle};
    use std::time::Duration;

    #[test]
    fn parses_local_and_remote_archive_inputs() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("日本語 pack.zip");
        std::fs::write(&path, [])?;
        let archive = ArchiveInput::parse(path.clone().into_os_string())?;
        assert_eq!(archive.suggested_name(), "日本語 pack");
        assert!(matches!(archive, ArchiveInput::Local(local) if local == path));
        let file = Url::from_file_path(&path).unwrap();
        assert!(
            matches!(ArchiveInput::parse(file.to_string().into())?, ArchiveInput::Local(local) if local == path)
        );
        assert!(matches!(
            ArchiveInput::parse(r"C:\packs\example.zip".into())?,
            ArchiveInput::Local(_)
        ));
        assert!(matches!(
            ArchiveInput::parse("./missing.mrpack".into())?,
            ArchiveInput::Local(_)
        ));

        let archive = ArchiveInput::parse(
            " https://example.test/packs/Shared%20Pack.mrpack?fixture=yes#ignored ".into(),
        )?;
        assert_eq!(archive.suggested_name(), "Shared Pack");
        assert!(matches!(archive, ArchiveInput::Remote(url)
            if url.query() == Some("fixture=yes") && url.fragment().is_none()));
        let legacy = ArchiveInput::parse("http://example.test/download?client=y".into())?;
        assert!(matches!(legacy, ArchiveInput::Remote(url)
            if url.as_str() == "http://example.test/download/file"));
        Ok(())
    }

    #[test]
    fn parses_provider_install_links() -> Result<()> {
        for link in [
            "modrinth://modpack/fabulously-optimized",
            "modrinth://modpack/fabulously-optimized/",
            "MODRINTH://MODPACK/%20fabulously-optimized%20",
        ] {
            assert!(
                matches!(ArchiveInput::parse(link.into())?, ArchiveInput::Modrinth(id)
                if id == "fabulously-optimized")
            );
        }
        for link in [
            "curseforge://install?addonId=123&fileId=456",
            "prismlauncher://install?platform=CurseForge&addonId=123&fileId=456",
            "prism-rust://install?platform=curseforge&fileId=456&addonId=123",
        ] {
            assert!(matches!(
                ArchiveInput::parse(link.into())?,
                ArchiveInput::CurseForge {
                    project_id: 123,
                    file_id: 456
                }
            ));
        }
        for link in [
            "modrinth://modpack/",
            "modrinth://mod/sodium",
            "modrinth://modpack/fabulously-optimized/version/latest",
            "modrinth://modpack/fabulously-optimized%2Fversion",
            "curseforge://install?fileId=456",
            "curseforge://install?addonId=abc&fileId=456",
            "curseforge://install?addonId=0&fileId=456",
            "curseforge://install?addonId=4294967296&fileId=456",
            "prismlauncher://install?platform=other&addonId=123&fileId=456",
        ] {
            assert!(ArchiveInput::parse(link.into()).is_err(), "{link}");
        }
        Ok(())
    }

    #[test]
    fn unwraps_prism_import_links_with_one_decoding_pass() -> Result<()> {
        let target = "https%3A%2F%2Fexample.test%2Fpacks%2FMy%2520Pack.zip%3Fsignature%3Da+b%252Bc";
        for prefix in [
            "prismlauncher://import?url=",
            "prismlauncher://import/",
            "prismlauncher://launcher/ImPoRt/",
            "prism-rust://import?url=",
        ] {
            let raw = format!("{prefix}{target}");
            let archive = ArchiveInput::parse(raw.into())?;
            assert_eq!(archive.suggested_name(), "My Pack");
            assert!(matches!(archive, ArchiveInput::Remote(url)
                if url.as_str() == "https://example.test/packs/My%20Pack.zip?signature=a+b%2Bc"));
        }
        for link in [
            "prismlauncher://import",
            "prismlauncher://launcher/import?url=",
            "prismlauncher://import?url=file%3A%2F%2F%2Ftmp%2Farchive.zip",
            "prismlauncher://import?url=modrinth%3A%2F%2Fmodpack%2Fexample",
            "prismlauncher://launcher/important?url=https%3A%2F%2Fexample.test%2Farchive.zip",
            "prismlauncher://import/%ZZ",
        ] {
            assert!(ArchiveInput::parse(link.into()).is_err(), "{link}");
        }
        Ok(())
    }

    #[test]
    fn disallows_credentials_and_unsafe_redirects() -> Result<()> {
        for link in [
            "https://user:pw@example.test/archive.zip",
            "https://@example.test/archive.zip",
            "modrinth://user@modpack/example",
            "prismlauncher://import?url=https%3A%2F%2Fuser%3Apw%40example.test%2Farchive.zip",
            "ftp://example.test/archive.zip",
            "javascript:alert(1)",
        ] {
            assert!(ArchiveInput::parse(link.into()).is_err(), "{link}");
        }
        let http = Url::parse("http://example.test/archive.zip")?;
        let https = Url::parse("https://example.test/archive.zip")?;
        let file = Url::parse("file:///local/archive.zip")?;
        assert!(may_follow_redirect(std::slice::from_ref(&http), &http));
        assert!(may_follow_redirect(std::slice::from_ref(&http), &https));
        assert!(!may_follow_redirect(&[http.clone(), https.clone()], &http));
        assert!(!may_follow_redirect(std::slice::from_ref(&https), &file));
        assert!(!may_follow_redirect(&vec![https.clone(); 5], &https));
        Ok(())
    }

    fn http_fixture(responses: Vec<&'static str>) -> (Url, JoinHandle<Vec<Vec<String>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = Url::parse(&format!("http://{}", listener.local_addr().unwrap())).unwrap();
        let worker = thread::spawn(move || {
            responses
                .into_iter()
                .map(|response| {
                    let (mut stream, _) = listener.accept().unwrap();
                    stream
                        .set_read_timeout(Some(Duration::from_secs(5)))
                        .unwrap();
                    let lines = BufReader::new(&mut stream)
                        .lines()
                        .map(|line| line.unwrap())
                        .take_while(|line| !line.is_empty())
                        .collect();
                    stream.write_all(response.as_bytes()).unwrap();
                    lines
                })
                .collect()
        });
        (base, worker)
    }

    #[test]
    fn import_retries_404_with_original_url_and_reports_real_attempts() -> Result<()> {
        use crate::system::progress::RetryDecision;
        const MISSING: &str = "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
        const OK: &str = "HTTP/1.1 200 OK\r\nContent-Length: 7\r\nConnection: close\r\n\r\nfixture";
        for succeed in [false, true] {
            let (base, requests) = http_fixture(vec![MISSING, MISSING, if succeed { OK } else { MISSING }]);
            let url = base.join("pack.zip?token=fixture")?;
            let progress = TaskProgress::noop();
            let worker = {
                let progress = progress.clone();
                thread::spawn(move || download_import_with_retry(&url, progress.cancelled_flag(), &progress))
            };
            for number in 1..=if succeed { 2 } else { 3 } {
                let deadline = std::time::Instant::now() + Duration::from_secs(8);
                let prompt = loop {
                    if let Some(prompt) = progress.snapshot().retry_prompt
                        && prompt.attempt == number
                    {
                        break prompt;
                    }
                    if std::time::Instant::now() >= deadline || worker.is_finished() {
                        progress.abort();
                        bail!("Missing archive retry prompt {number}");
                    }
                    thread::sleep(Duration::from_millis(5));
                };
                assert_eq!(prompt.total_requests, 1);
                assert_eq!(prompt.failed_requests.len(), 1);
                assert_eq!(prompt.failed_requests[0].url, base.join("pack.zip")?.as_str());
                assert!(prompt.failed_requests[0].error.contains("404"));
                progress.resolve_retry_prompt(prompt.id, if number == 3 {
                    RetryDecision::Abort
                } else {
                    RetryDecision::Retry
                });
            }
            let result = worker.join().unwrap();
            if succeed {
                assert_eq!(std::fs::read(result?.file.path())?, b"fixture");
            } else {
                assert!(result.is_err() && progress.is_cancelled());
            }
            let lines = requests.join().unwrap();
            assert_eq!(lines.len(), 3);
            assert!(lines.iter().all(|req| req[0].starts_with("GET /pack.zip?token=fixture ")));
        }
        Ok(())
    }

    #[test]
    fn streams_http_redirect_to_owned_archive_with_progress() -> Result<()> {
        let (base, requests) = http_fixture(vec![
            "HTTP/1.1 302 Found\r\nLocation: /packs/final.zip\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            "HTTP/1.1 200 OK\r\nContent-Length: 7\r\nConnection: close\r\n\r\nfixture",
        ]);
        let source = base.join("/archive.zip?secret=fictional")?;
        let mut progress = Vec::new();
        let mut archive = download_remote(&source, &AtomicBool::new(false), |size, total| {
            progress.push((size, total))
        })?;
        let temporary = archive.path().to_owned();
        assert!(temporary.is_file());
        let mut downloaded = Vec::new();
        archive.read_to_end(&mut downloaded)?;
        assert_eq!(downloaded, b"fixture");
        assert_eq!(progress.first(), Some(&(0, 7)));
        assert_eq!(progress.last(), Some(&(7, 7)));
        assert!(
            progress
                .iter()
                .all(|(size, total)| size <= total && *total == 7)
        );
        drop(archive);
        assert!(!temporary.exists());
        let requests = requests.join().unwrap();
        assert!(requests[0][0].starts_with("GET /archive.zip?secret=fictional "));
        assert!(requests[1][0].starts_with("GET /packs/final.zip "));
        assert!(
            !requests[1]
                .iter()
                .any(|line| line.to_ascii_lowercase().starts_with("referer:"))
        );
        Ok(())
    }

    #[test]
    fn handles_unknown_lengths_and_redacts_download_errors() -> Result<()> {
        let (base, requests) = http_fixture(vec![
            "HTTP/1.1 200 OK\r\nConnection: close\r\n\r\nfixture",
            "HTTP/1.1 200 OK\r\nContent-Length: 10\r\nConnection: close\r\n\r\npartial",
            "HTTP/1.1 429 Too Many Requests\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            "HTTP/1.1 302 Found\r\nLocation: file:///local/?secret=redirect-fixture\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        ]);
        let source = base.join("/archive.zip?secret=origin-fixture")?;
        let cancel = AtomicBool::new(false);
        let mut progress = Vec::new();
        download_remote(&source, &cancel, |size, total| progress.push((size, total)))?;
        assert_eq!(progress.first(), Some(&(0, 0)));
        assert_eq!(progress.last(), Some(&(7, 0)));
        assert!(progress.iter().all(|(_, total)| *total == 0));

        let invalid = download_remote(&source, &cancel, |_, _| {}).unwrap_err();
        assert!(!format!("{invalid:#}").contains("origin-fixture"));
        let status = download_remote(&source, &cancel, |_, _| {}).unwrap_err();
        assert!(status.to_string().contains("429"));
        let redirect = download_remote(&source, &cancel, |_, _| {}).unwrap_err();
        assert!(!format!("{redirect:#}").contains("origin-fixture"));
        assert!(!format!("{redirect:#}").contains("redirect-fixture"));
        assert_eq!(requests.join().unwrap().len(), 4);
        cancel.store(true, Ordering::Relaxed);
        let cancelled = download_remote(&source, &cancel, |_, _| {}).unwrap_err();
        assert!(cancelled.to_string().contains("cancelled"));
        Ok(())
    }

    #[test]
    fn enforces_max_download_limit_even_without_content_length() -> Result<()> {
        let (base, requests) = http_fixture(vec![
            "HTTP/1.1 200 OK\r\nContent-Length: 268435457\r\nConnection: close\r\n\r\n",
        ]);
        let source = base.join("/oversized.zip")?;
        let err = download_remote(&source, &AtomicBool::new(false), |_, _| {}).unwrap_err();
        assert!(
            err.to_string().contains("limit"),
            "expected size limit error, got: {err}"
        );
        assert_eq!(requests.join().unwrap().len(), 1);
        Ok(())
    }

    #[test]
    fn download_remote_with_progress_streams_bytes_speed_eta_to_task_progress() -> Result<()> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let base = Url::parse(&format!("http://{}", listener.local_addr()?))?;
        let part1 = vec![b'a'; 24 * 1024];
        let part2 = vec![b'b'; 24 * 1024];
        let total_len = part1.len() + part2.len();
        let (first_chunk_tx, first_chunk_rx) = std::sync::mpsc::channel();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut reader = BufReader::new(&mut stream);
            let mut line = String::new();
            while reader.read_line(&mut line).unwrap() > 0 {
                if line == "\r\n" || line == "\n" {
                    break;
                }
                line.clear();
            }
            let hdr = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {total_len}\r\nConnection: close\r\n\r\n"
            );
            stream.write_all(hdr.as_bytes()).unwrap();
            stream.write_all(&part1).unwrap();
            stream.flush().unwrap();
            first_chunk_rx.recv_timeout(Duration::from_secs(5)).unwrap();
            thread::sleep(Duration::from_millis(65));
            stream.write_all(&part2).unwrap();
        });

        let url = base.join("/packs/my-pack.mrpack?token=secret#frag")?;
        let progress = crate::system::progress::TaskProgress::noop();
        let mut callbacks = Vec::new();
        let mut first_chunk_tx = Some(first_chunk_tx);
        let mut downloaded = download_remote_with_progress(
            &url,
            progress.cancelled_flag(),
            Some(&progress),
            |done, total| {
                callbacks.push((done, total));
                // Measure the pause from the first received bytes, even under concurrent tests.
                if done > 0 && let Some(sender) = first_chunk_tx.take() {
                    sender.send(()).unwrap();
                }
            },
        )?;
        server.join().unwrap();

        let mut body = Vec::new();
        downloaded.read_to_end(&mut body)?;
        assert_eq!(body.len(), total_len);
        assert_eq!(callbacks.first(), Some(&(0, total_len as u64)));
        assert_eq!(callbacks.last(), Some(&(total_len as u64, total_len as u64)));

        let snap = progress.snapshot();
        assert!(!snap.is_multi_step);
        assert!(snap.status.starts_with("Requesting http://"));
        assert!(!snap.status.contains("frag"));
        assert_eq!(snap.current, total_len as u64);
        assert_eq!(snap.total, Some(total_len as u64));
        assert!(
            snap.details.contains(" /s ("),
            "expected speed/ETA telemetry in details, got {:?}",
            snap.details
        );
        Ok(())
    }
    #[test]
    fn remote_resource_uses_download_filename_and_rejects_path_traversal() -> Result<()> {
        let (base, requests) = http_fixture(vec![
            "HTTP/1.1 200 OK\r\nContent-Disposition: attachment; filename=\"fallback.zip\"; filename*=UTF-8''Example%20Mod.jar\r\nContent-Length: 4\r\nConnection: close\r\n\r\nfile",
            "HTTP/1.1 200 OK\r\nContent-Disposition: attachment; filename=\"../target.jar\"\r\nContent-Length: 4\r\nConnection: close\r\n\r\nfile",
        ]);
        let cancel = AtomicBool::new(false);
        let named = download_named_remote_with_progress(&base.join("download")?, &cancel, None)?;
        let rejected = download_named_remote_with_progress(&base.join("correct.zip")?, &cancel, None)?;
        assert_eq!(named.filename, "Example Mod.jar");
        assert_eq!(rejected.filename, "correct.zip");
        assert_eq!(requests.join().unwrap().len(), 2);
        Ok(())
    }
}
