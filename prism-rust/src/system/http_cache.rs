use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime};

use anyhow::{Context, Result, ensure};
use reqwest::blocking::Client;
use reqwest::header::{ETAG, HeaderMap, IF_MODIFIED_SINCE, IF_NONE_MATCH, LAST_MODIFIED};
use reqwest::{StatusCode, Url};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tempfile::NamedTempFile;

#[derive(Clone, Copy)]
pub(crate) enum CacheMode {
    Reuse(Duration),
    Reload,
}

#[derive(Default, Deserialize, Serialize)]
struct Validators {
    url: String,
    sha256: String,
    etag: Option<String>,
    last_modified: Option<String>,
}

struct Cached<T> {
    value: T,
    modified: SystemTime,
    validators: Option<Validators>,
}

pub(crate) fn get<T>(
    client: &Client,
    url: &Url,
    path: &Path,
    limit: u64,
    mode: CacheMode,
    cancelled: Option<&AtomicBool>,
    decode: impl Fn(&[u8]) -> Result<T>,
) -> Result<T> {
    let check_cancelled = || -> Result<()> {
        ensure!(
            !cancelled.is_some_and(|flag| flag.load(Ordering::Relaxed)),
            "Metadata request was canceled"
        );
        Ok(())
    };
    check_cancelled()?;
    let validators_path = path.with_file_name(".http-validators").join(
        path.file_name()
            .context("Metadata cache path has no filename")?,
    );
    let cached = match mode {
        CacheMode::Reuse(freshness) => {
            match read_cached(url, path, &validators_path, limit, &decode).ok() {
                Some(cached) if cached.modified.elapsed().is_ok_and(|age| age < freshness) => {
                    return Ok(cached.value);
                }
                cached => cached,
            }
        }
        CacheMode::Reload => None,
    };
    let validators = cached
        .as_ref()
        .and_then(|cached| cached.validators.as_ref());
    let mut request = client.get(url.clone());
    if let Some(validators) = validators {
        if let Some(etag) = &validators.etag {
            request = request.header(IF_NONE_MATCH, etag.as_str());
        }
        if let Some(modified) = &validators.last_modified {
            request = request.header(IF_MODIFIED_SINCE, modified.as_str());
        }
    }
    let response = request.send();
    check_cancelled()?;
    let response = match response {
        Err(error) if error.is_connect() || error.is_timeout() => {
            return cached
                .map(|cached| cached.value)
                .ok_or(error)
                .with_context(|| format!("Request metadata from {url}"));
        }
        result => result.with_context(|| format!("Request metadata from {url}"))?,
    };
    if response.status() == StatusCode::NOT_MODIFIED {
        ensure!(
            validators.is_some_and(
                |validators| validators.etag.is_some() || validators.last_modified.is_some()
            ),
            "Unexpected HTTP 304 from {url}"
        );
        if fs::symlink_metadata(path).is_ok_and(|metadata| metadata.is_file())
            && let Ok(file) = File::options().write(true).open(path)
        {
            let _ = file.set_modified(SystemTime::now());
        }
        return Ok(cached
            .context("Metadata HTTP 304 has no validated cached response")?
            .value);
    }
    ensure!(
        response.status().is_success(),
        "Metadata server returned HTTP {} for {url}",
        response.status()
    );
    let mut validators = if response.url() == url {
        response_validators(response.headers(), url)
    } else {
        Validators {
            url: url.to_string(),
            ..Default::default()
        }
    };
    let body = super::http::read_limited_bytes(response, limit, cancelled)?;
    let value = decode(&body).with_context(|| format!("Validate metadata from {url}"))?;
    check_cancelled()?;
    validators.sha256 = hash(&body);
    let saved = publish(path, &body)
        .and_then(|()| publish(&validators_path, &serde_json::to_vec(&validators)?));
    if let Err(error) = saved {
        eprintln!("Could not cache metadata at {}: {error:#}", path.display());
    }
    Ok(value)
}

fn response_validators(headers: &HeaderMap, url: &Url) -> Validators {
    let read = |name| {
        headers
            .get(name)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned)
    };
    Validators {
        url: url.to_string(),
        etag: read(ETAG),
        last_modified: read(LAST_MODIFIED),
        ..Default::default()
    }
}

fn read_cached<T>(
    url: &Url,
    path: &Path,
    validators_path: &Path,
    limit: u64,
    decode: impl FnOnce(&[u8]) -> Result<T>,
) -> Result<Cached<T>> {
    ensure!(
        fs::symlink_metadata(path)?.is_file(),
        "Metadata cache path is not a regular file"
    );
    let payload = File::open(path)?;
    let metadata = payload.metadata()?;
    ensure!(
        metadata.is_file() && metadata.len() <= limit,
        "Invalid metadata cache file"
    );
    let mut body = Vec::new();
    payload.take(limit + 1).read_to_end(&mut body)?;
    ensure!(
        body.len() as u64 <= limit,
        "Metadata cache exceeds its size limit"
    );
    let validators = match File::open(validators_path) {
        Ok(file) => {
            let mut bytes = Vec::new();
            file.take(16_385).read_to_end(&mut bytes)?;
            ensure!(bytes.len() <= 16_384, "Invalid metadata cache validators");
            let validators: Validators = serde_json::from_slice(&bytes)?;
            ensure!(
                validators.url == url.as_str() && validators.sha256 == hash(&body),
                "Metadata cache does not match its validators"
            );
            Some(validators)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(error.into()),
    };
    Ok(Cached {
        value: decode(&body)?,
        modified: metadata.modified()?,
        validators,
    })
}

fn hash(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn publish(path: &Path, bytes: &[u8]) -> Result<()> {
    let parent = path.parent().context("Metadata cache path has no parent")?;
    fs::create_dir_all(parent)?;
    let mut file = NamedTempFile::new_in(parent)?;
    file.write_all(bytes)?;
    file.persist(path).map_err(|error| error.error)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader};
    use std::net::TcpListener;
    use std::thread;

    use super::*;

    #[test]
    fn revalidates_stale_documents_and_reloads_without_validators() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("data.json");
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let url = Url::parse(&format!("http://{}/data.json", listener.local_addr()?))?;
        let server = thread::spawn(move || -> Result<()> {
            for (with_validators, status, etag, body) in [
                (false, "200 OK", "\"first\"", "1"),
                (true, "304 Not Modified", "\"first\"", ""),
                (false, "200 OK", "\"second\"", "2"),
                (false, "200 OK", "\"invalid\"", "false"),
                (false, "404 Not Found", "", ""),
                (false, "200 OK", "\"third\"", "3"),
            ] {
                let (mut stream, _) = listener.accept()?;
                stream.set_read_timeout(Some(Duration::from_secs(3)))?;
                let mut reader = BufReader::new(&mut stream);
                let mut headers = String::new();
                loop {
                    let mut line = String::new();
                    let n = reader.read_line(&mut line)?;
                    if n == 0 || line == "\r\n" {
                        break;
                    }
                    headers.push_str(&line.to_ascii_lowercase());
                }
                assert_eq!(
                    headers.contains("if-none-match: \"first\""),
                    with_validators
                );
                assert_eq!(
                    headers.contains("if-modified-since: fri, 04 dec 2026 12:00:00 gmt"),
                    with_validators
                );
                write!(
                    stream,
                    "HTTP/1.1 {status}\r\nETag: {etag}\r\nLast-Modified: Fri, 04 Dec 2026 12:00:00 GMT\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )?;
            }
            Ok(())
        });
        let client = Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(3))
            .build()?;
        let request = |mode| {
            get(&client, &url, &path, 512, mode, None, |body| {
                Ok(serde_json::from_slice::<u32>(body)?)
            })
        };
        let fresh = CacheMode::Reuse(Duration::from_secs(60));
        let stale = CacheMode::Reuse(Duration::ZERO);
        assert_eq!(request(fresh)?, 1);
        assert_eq!(request(fresh)?, 1);
        assert_eq!(request(stale)?, 1);
        assert_eq!(request(CacheMode::Reload)?, 2);
        assert!(request(CacheMode::Reload).is_err());
        assert!(request(CacheMode::Reload).is_err());
        assert_eq!(fs::read(&path)?, b"2");
        // A valid JSON body whose bytes no longer match its cached ETag
        // cannot be accepted as fresh or used in a conditional request.
        fs::write(&path, b"9")?;
        assert_eq!(request(fresh)?, 3);
        server.join().expect("metadata test HTTP server")?;
        assert_eq!(request(stale)?, 3);
        Ok(())
    }
}
