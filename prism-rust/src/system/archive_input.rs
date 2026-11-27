use anyhow::{Context, Result, bail, ensure};
use reqwest::{StatusCode, Url, redirect};
use std::ffi::OsString;
use std::io::{Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tempfile::NamedTempFile;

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

pub(crate) fn download_remote(
    url: &Url,
    cancelled: &AtomicBool,
    on_progress: impl FnMut(u64, u64),
) -> Result<NamedTempFile> {
    download_remote_with_url_filter(url, cancelled, is_http_url, on_progress)
}

pub(crate) fn download_remote_with_url_filter(
    url: &Url,
    cancelled: &AtomicBool,
    allow_url: fn(&Url) -> bool,
    mut on_progress: impl FnMut(u64, u64),
) -> Result<NamedTempFile> {
    let check_cancelled = || {
        ensure!(
            !cancelled.load(Ordering::Relaxed),
            "Archive download cancelled"
        );
        Ok(())
    };
    check_cancelled()?;
    ensure!(allow_url(url), "Invalid HTTP or HTTPS archive URL");
    let client = crate::system::http::client_builder(
        crate::system::http::configured_timeout().max(Duration::from_secs(300)),
    )?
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
    let mut response = client
        .get(url.clone())
        .send()
        .map_err(reqwest::Error::without_url)
        .context("Download archive")?;
    let status = response.status();
    ensure!(
        status.is_success() && status != StatusCode::PARTIAL_CONTENT,
        "Archive server returned HTTP {status}"
    );
    const MAX_ARCHIVE_BYTES: u64 = 256 * 1024 * 1024;
    let expected_size = response.content_length();
    ensure!(
        expected_size.is_none_or(|expected| expected <= MAX_ARCHIVE_BYTES),
        "Archive download exceeds the {MAX_ARCHIVE_BYTES}-byte size limit"
    );
    let mut archive = tempfile::Builder::new()
        .prefix("prism-rust-archive-")
        .suffix(".zip")
        .tempfile()
        .context("Create temporary archive")?;
    let mut size = 0_u64;
    let mut buffer = [0; 64 * 1024];
    loop {
        check_cancelled()?;
        on_progress(size, expected_size.unwrap_or(0));
        let read = response
            .read(&mut buffer)
            // A response read error can include the request URL or redirect target.
            .map_err(|_| anyhow::anyhow!("Could not read the archive response"))?;
        if read == 0 {
            break;
        }
        size = size
            .checked_add(read as u64)
            .context("Archive download size overflow")?;
        ensure!(
            size <= MAX_ARCHIVE_BYTES,
            "Archive download exceeds the {MAX_ARCHIVE_BYTES}-byte size limit"
        );
        ensure!(
            expected_size.is_none_or(|expected| size <= expected),
            "Archive download exceeds its declared size"
        );
        archive
            .write_all(&buffer[..read])
            .context("Write the temporary archive")?;
    }
    check_cancelled()?;
    ensure!(size > 0, "Archive server returned an empty file");
    ensure!(
        expected_size.is_none_or(|expected| size == expected),
        "Archive download size did not match the server response"
    );
    archive
        .as_file_mut()
        .rewind()
        .context("Rewind the temporary archive")?;
    Ok(archive)
}

fn may_follow_redirect(previous: &[Url], next: &Url) -> bool {
    previous.len() < 5
        && is_http_url(next)
        && (next.scheme() == "https" || previous.iter().all(|url| url.scheme() == "http"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::net::TcpListener;
    use std::thread::{self, JoinHandle};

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
}
