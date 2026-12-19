//! Persistent cache for public launcher responses and verified metadata files.

use std::collections::hash_map::DefaultHasher;
use std::fs::{self, File};
use std::hash::{Hash, Hasher};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime};

use anyhow::{Context, Result, ensure};
use reqwest::blocking::{Client, Request, RequestBuilder, Response};
use reqwest::header::{
    AGE, AUTHORIZATION, CACHE_CONTROL, COOKIE, DATE, ETAG, EXPIRES, HeaderMap, IF_MODIFIED_SINCE,
    IF_NONE_MATCH, LAST_MODIFIED, RANGE, SET_COOKIE, VARY,
};
use reqwest::{Method, StatusCode, Url};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tempfile::NamedTempFile;

#[derive(Clone, Copy)]
pub(crate) enum CacheMode {
    Reuse(Duration),
    Revalidate,
    Reload,
    Offline,
    Bypass,
    /// The decoder must verify the content-addressed object's expected digest.
    Immutable,
}

pub(crate) const CATALOG_MODE: CacheMode = CacheMode::Reuse(Duration::from_secs(300));
pub(crate) const ARTWORK_MODE: CacheMode = CacheMode::Reuse(Duration::from_secs(24 * 60 * 60));

pub(crate) fn success(response: &Response) -> Result<()> {
    response
        .error_for_status_ref()
        .map_err(reqwest::Error::without_url)?;
    ensure!(
        response.status().is_success(),
        "Unexpected HTTP {}",
        response.status()
    );
    Ok(())
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum Family {
    General,
    Java,
    Feed,
    Modrinth,
    CurseForge,
    Ftb,
    AtLauncher,
    Technic,
    Artwork,
}

impl Family {
    fn directory(self) -> &'static str {
        match self {
            Self::General => "general",
            Self::Java => "java",
            Self::Feed => "feed",
            Self::Modrinth => "ModrinthPacks",
            Self::CurseForge => "FlamePacks",
            Self::Ftb => "FTBPacks",
            Self::AtLauncher => "ATLauncherPacks",
            Self::Technic => "TechnicPacks",
            Self::Artwork => "artwork",
        }
    }
}

static ROOT: OnceLock<PathBuf> = OnceLock::new();
static ENTRY_LOCKS: [Mutex<()>; 64] = [const { Mutex::new(()) }; 64];
static PUBLISH_LOCK: Mutex<()> = Mutex::new(());
static EPOCH: AtomicU64 = AtomicU64::new(0);

pub(crate) fn initialize(root: &Path) {
    // The data directory is fixed for a launcher process, including portable launches.
    let _ = ROOT.set(root.to_owned());
}

pub(crate) fn root() -> Option<&'static Path> {
    ROOT.get().map(PathBuf::as_path)
}

/// Cache clear invalidates in-flight responses before removing files.
pub(crate) fn reset<T>(remove: impl FnOnce() -> T) -> T {
    let _lock = PUBLISH_LOCK
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    EPOCH.fetch_add(1, Ordering::Relaxed);
    remove()
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default)]
struct Validators {
    url: String,
    sha256: String,
    etag: Option<String>,
    last_modified: Option<String>,
    validated_at: Option<u64>,
    max_age: Option<u64>,
    explicit_max_age: bool,
    initial_age: u64,
    must_revalidate: bool,
}

struct Cached<T> {
    value: T,
    modified: SystemTime,
    validators: Option<Validators>,
}

impl<T> Cached<T> {
    fn fresh(&self, mode: CacheMode, now: SystemTime) -> bool {
        match mode {
            CacheMode::Immutable => true,
            CacheMode::Reuse(fallback) if !fallback.is_zero() => {
                let (validated_at, max_age, initial_age) =
                    self.validators.as_ref().map_or((None, None, 0), |entry| {
                        (entry.validated_at, entry.max_age, entry.initial_age)
                    });
                let validated = validated_at
                    .and_then(|seconds| {
                        SystemTime::UNIX_EPOCH.checked_add(Duration::from_secs(seconds))
                    })
                    .unwrap_or(self.modified);
                now.duration_since(validated).ok().is_some_and(|elapsed| {
                    elapsed.saturating_add(Duration::from_secs(initial_age))
                        < max_age.map_or(fallback, Duration::from_secs)
                })
            }
            _ => false,
        }
    }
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
    execute_cached(
        client,
        client.get(url.clone()).build()?,
        Some((path, url.as_str())),
        limit,
        mode,
        cancelled,
        &|response| {
            ensure!(
                response.status().is_success(),
                "Metadata server returned HTTP {} for {url}",
                response.status()
            );
            Ok(())
        },
        &decode,
    )
}

/// Public API and artwork callers retain their client, status handling and payload validation.
/// Request headers are hashed into the identity. Account and private requests bypass storage.
pub(crate) fn request<T>(
    family: Family,
    request: RequestBuilder,
    limit: u64,
    mode: CacheMode,
    cancelled: Option<&AtomicBool>,
    validate_status: impl Fn(&Response) -> Result<()>,
    decode: impl Fn(&[u8]) -> Result<T>,
) -> Result<T> {
    request_in(
        root(),
        family,
        request,
        limit,
        mode,
        cancelled,
        validate_status,
        decode,
    )
}

#[allow(clippy::too_many_arguments)]
fn request_in<T>(
    root: Option<&Path>,
    family: Family,
    request: RequestBuilder,
    limit: u64,
    mode: CacheMode,
    cancelled: Option<&AtomicBool>,
    validate_status: impl Fn(&Response) -> Result<()>,
    decode: impl Fn(&[u8]) -> Result<T>,
) -> Result<T> {
    let (client, request) = request.build_split();
    let request = request.map_err(reqwest::Error::without_url)?;
    let cache = root.and_then(|root| {
        let key = public_identity(family, &request)?;
        Some((
            root.join("cache/http").join(family.directory()).join(&key),
            key,
        ))
    });
    execute_cached(
        &client,
        request,
        cache
            .as_ref()
            .map(|(path, key)| (path.as_path(), key.as_str())),
        limit,
        mode,
        cancelled,
        &validate_status,
        &decode,
    )
}

fn public_identity(family: Family, request: &Request) -> Option<String> {
    let url = request.url();
    let headers = request.headers();
    if request.method() != Method::GET
        || request.body().is_some()
        || !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
        || headers.contains_key(AUTHORIZATION)
        || headers.contains_key(COOKIE)
        || headers.contains_key(RANGE)
        || headers.contains_key(IF_NONE_MATCH)
        || headers.contains_key(IF_MODIFIED_SINCE)
        || url.query_pairs().any(|(key, _)| {
            matches!(
                key.to_ascii_lowercase().as_str(),
                "token"
                    | "access_token"
                    | "api_key"
                    | "apikey"
                    | "signature"
                    | "secret"
                    | "password"
            )
        })
        || headers.iter().any(|(name, value)| {
            value.is_sensitive() && !(matches!(family, Family::CurseForge) && name == "x-api-key")
        })
    {
        return None;
    }
    let mut digest = Sha256::new();
    let mut append = |bytes: &[u8]| {
        digest.update((bytes.len() as u64).to_be_bytes());
        digest.update(bytes);
    };
    append(url.as_str().as_bytes());
    let mut fields: Vec<_> = headers.iter().collect();
    fields.sort_by(|(a, _), (b, _)| a.as_str().cmp(b.as_str()));
    for (name, value) in fields {
        append(name.as_str().as_bytes());
        append(value.as_bytes());
    }
    Some(format!("{:x}", digest.finalize()))
}

fn check_cancelled(cancelled: Option<&AtomicBool>) -> Result<()> {
    ensure!(
        !cancelled.is_some_and(|flag| flag.load(Ordering::Relaxed)),
        "Metadata request was canceled"
    );
    Ok(())
}

fn validators_path(path: &Path) -> Result<PathBuf> {
    Ok(path
        .with_file_name(".http-validators")
        .join(path.file_name().context("Cache path has no filename")?))
}

#[allow(clippy::too_many_arguments)]
fn execute_cached<T>(
    client: &Client,
    mut request: Request,
    cache: Option<(&Path, &str)>,
    limit: u64,
    mode: CacheMode,
    cancelled: Option<&AtomicBool>,
    validate_status: &impl Fn(&Response) -> Result<()>,
    decode: &impl Fn(&[u8]) -> Result<T>,
) -> Result<T> {
    check_cancelled(cancelled)?;
    let Some((path, identity)) = cache.filter(|_| !matches!(mode, CacheMode::Bypass)) else {
        ensure!(
            !matches!(mode, CacheMode::Offline),
            "No cache available for offline request"
        );
        let response = client
            .execute(request)
            .map_err(reqwest::Error::without_url)?;
        check_cancelled(cancelled)?;
        validate_status(&response)?;
        let body = super::http::read_limited_bytes(response, limit, cancelled)?;
        return decode(&body);
    };
    let mut hasher = DefaultHasher::new();
    path.hash(&mut hasher);
    let _entry = ENTRY_LOCKS[(hasher.finish() as usize) % ENTRY_LOCKS.len()]
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    check_cancelled(cancelled)?;
    let epoch = EPOCH.load(Ordering::Relaxed);
    let sidecar = validators_path(path)?;
    let read = || read_cached(identity, path, &sidecar, limit, decode);
    let cached = match mode {
        CacheMode::Offline => {
            let value = read()
                .with_context(|| {
                    format!(
                        "Cached metadata is missing or invalid at {}",
                        path.display()
                    )
                })?
                .value;
            check_cancelled(cancelled)?;
            return Ok(value);
        }
        CacheMode::Reload => None,
        _ => match read().ok() {
            Some(cached) if cached.fresh(mode, SystemTime::now()) => return Ok(cached.value),
            cached => cached,
        },
    };
    let validators = cached
        .as_ref()
        .and_then(|cached| cached.validators.as_ref());
    let url = request.url().clone();
    let plain_request = request.try_clone();
    if let Some(validators) = validators {
        if let Some(etag) = &validators.etag {
            request.headers_mut().insert(IF_NONE_MATCH, etag.parse()?);
        }
        if let Some(modified) = &validators.last_modified {
            request
                .headers_mut()
                .insert(IF_MODIFIED_SINCE, modified.parse()?);
        }
    }
    let response = client.execute(request);
    check_cancelled(cancelled)?;
    let mut response = match response {
        Err(error) if error.is_connect() || error.is_timeout() => {
            return cached
                .filter(|cached| {
                    !matches!(mode, CacheMode::Revalidate)
                        && !cached
                            .validators
                            .as_ref()
                            .is_some_and(|entry| entry.must_revalidate)
                })
                .map(|cached| cached.value)
                .ok_or_else(|| error.without_url())
                .context("Request cached metadata");
        }
        result => result.map_err(reqwest::Error::without_url)?,
    };
    if response.status() == StatusCode::NOT_MODIFIED {
        ensure!(
            validators.is_some_and(|entry| entry.etag.is_some() || entry.last_modified.is_some()),
            "Unexpected HTTP 304 for a request without cached validators"
        );
        // A file may be removed or changed while the server checks its validators.
        if let Ok(current) = read()
            && current.validators.as_ref().map(|entry| &entry.sha256)
                == validators.map(|entry| &entry.sha256)
        {
            let previous = validators.context("Missing cached validators")?;
            let (entry, store) = response_policy(
                response.headers(),
                &url,
                response.url(),
                identity,
                Some(previous),
                SystemTime::now(),
            );
            publish_if_current(epoch, || {
                if store {
                    publish(&sidecar, &serde_json::to_vec(&entry)?)?;
                    if let Ok(file) = File::options().write(true).open(path) {
                        let _ = file.set_modified(SystemTime::now());
                    }
                } else {
                    discard(path, &sidecar)?;
                }
                Ok(())
            });
            return Ok(current.value);
        }
        response = client
            .execute(plain_request.context("Could not retry a missing cached response")?)
            .map_err(reqwest::Error::without_url)?;
        check_cancelled(cancelled)?;
    }
    validate_status(&response)?;
    ensure!(
        response.status() != StatusCode::PARTIAL_CONTENT
            && response.status() != StatusCode::NOT_MODIFIED,
        "Incomplete HTTP cache response"
    );
    let (mut entry, store) = response_policy(
        response.headers(),
        &url,
        response.url(),
        identity,
        None,
        SystemTime::now(),
    );
    let body = super::http::read_limited_bytes(response, limit, cancelled)?;
    let value = decode(&body).context("Validate downloaded metadata")?;
    check_cancelled(cancelled)?;
    entry.sha256 = hash(&body);
    publish_if_current(epoch, || {
        if store {
            publish(path, &body)?;
            publish(&sidecar, &serde_json::to_vec(&entry)?)
        } else {
            discard(path, &sidecar)
        }
    });
    Ok(value)
}

fn header(headers: &HeaderMap, name: reqwest::header::HeaderName) -> Option<&str> {
    headers.get(name).and_then(|value| value.to_str().ok())
}

fn seconds(time: SystemTime) -> u64 {
    time.duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn http_date(value: &str) -> Option<u64> {
    let date = chrono::DateTime::parse_from_rfc2822(value)
        .ok()
        .or_else(|| super::http::parse_http_date_utc(value))?;
    u64::try_from(date.timestamp()).ok()
}

fn response_policy(
    headers: &HeaderMap,
    requested: &Url,
    actual: &Url,
    identity: &str,
    previous: Option<&Validators>,
    now: SystemTime,
) -> (Validators, bool) {
    let mut entry = previous.cloned().unwrap_or_default();
    entry.url = identity.to_owned();
    if requested == actual {
        if let Some(value) = header(headers, ETAG) {
            entry.etag = Some(value.to_owned());
        }
        if let Some(value) = header(headers, LAST_MODIFIED) {
            entry.last_modified = Some(value.to_owned());
        }
    } else {
        entry.etag = None;
        entry.last_modified = None;
    }
    let now = seconds(now);
    let date = header(headers, DATE).and_then(http_date).unwrap_or(now);
    entry.validated_at = Some(now);
    entry.initial_age = header(headers, AGE)
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or_default()
        .max(now.saturating_sub(date));
    let mut store = !headers.contains_key(SET_COOKIE);
    // Only cache representations whose request variation is covered by the key.
    for vary in headers
        .get_all(VARY)
        .iter()
        .filter_map(|value| value.to_str().ok())
    {
        store &= vary.split(',').all(|field| {
            matches!(
                field.trim().to_ascii_lowercase().as_str(),
                "accept" | "accept-encoding" | "x-api-key"
            )
        });
    }
    if headers.contains_key(CACHE_CONTROL) {
        entry.must_revalidate = false;
        entry.max_age = None;
        entry.explicit_max_age = false;
        let mut no_cache = false;
        for control in headers
            .get_all(CACHE_CONTROL)
            .iter()
            .filter_map(|value| value.to_str().ok())
        {
            for field in control.split(',') {
                let (name, value) = field.trim().split_once('=').unwrap_or((field.trim(), ""));
                match name.trim().to_ascii_lowercase().as_str() {
                    "no-store" | "private" => store = false,
                    "no-cache" => {
                        no_cache = true;
                        entry.must_revalidate = true;
                    }
                    "must-revalidate" => entry.must_revalidate = true,
                    "max-age" => {
                        entry.explicit_max_age = true;
                        let age = value.trim().trim_matches('"').parse::<u64>().unwrap_or(0);
                        entry.max_age = Some(entry.max_age.map_or(age, |current| current.min(age)));
                    }
                    _ => {}
                }
            }
        }
        if no_cache {
            entry.max_age = Some(0);
            entry.explicit_max_age = true;
        }
    }
    if !entry.explicit_max_age {
        if let Some(expires) = header(headers, EXPIRES) {
            entry.max_age = Some(http_date(expires).unwrap_or(0).saturating_sub(date));
        }
    }
    (entry, store)
}

fn publish_if_current(epoch: u64, publish: impl FnOnce() -> Result<()>) {
    let _lock = PUBLISH_LOCK
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    if epoch == EPOCH.load(Ordering::Relaxed)
        && let Err(error) = publish()
    {
        log::warn!(target: "launcher::cache", "Could not save HTTP cache entry: {error:#}");
    }
}

fn discard(path: &Path, validators: &Path) -> Result<()> {
    for file in [path, validators] {
        if fs::symlink_metadata(file).is_ok_and(|metadata| metadata.is_file()) {
            fs::remove_file(file)?;
        }
    }
    Ok(())
}

fn read_cached<T>(
    identity: &str,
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
    let validators = match fs::symlink_metadata(validators_path) {
        Ok(metadata) => {
            ensure!(metadata.is_file(), "Invalid metadata cache validators");
            let mut bytes = Vec::new();
            File::open(validators_path)?
                .take(16_385)
                .read_to_end(&mut bytes)?;
            ensure!(bytes.len() <= 16_384, "Invalid metadata cache validators");
            let validators: Validators = serde_json::from_slice(&bytes)?;
            ensure!(
                validators.url == identity && validators.sha256 == hash(&body),
                "Metadata cache does not match its validators"
            );
            // Reject malformed local header values before using them in a request.
            for value in [
                validators.etag.as_deref(),
                validators.last_modified.as_deref(),
            ]
            .into_iter()
            .flatten()
            {
                reqwest::header::HeaderValue::from_str(value)?;
            }
            Some(validators)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            // Preserve existing named cache files from older launcher versions.
            // Hashed response entries must always have their integrity record.
            ensure!(
                identity.contains("://"),
                "Cached HTTP response has no validators"
            );
            None
        }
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
    fn server_expiry_and_age_control_freshness_and_offline_policy() -> Result<()> {
        let url = Url::parse("https://example.test/catalog.json")?;
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        let mut headers = HeaderMap::new();
        headers.insert(
            CACHE_CONTROL,
            "public, max-age=\"60\", must-revalidate".parse()?,
        );
        headers.insert(AGE, "15".parse()?);
        let (entry, store) = response_policy(&headers, &url, &url, "key", None, now);
        assert!(store && entry.must_revalidate);
        let cached = Cached {
            value: (),
            modified: now,
            validators: Some(entry.clone()),
        };
        assert!(cached.fresh(CATALOG_MODE, now + Duration::from_secs(44)));
        assert!(!cached.fresh(CATALOG_MODE, now + Duration::from_secs(45)));
        assert!(!cached.fresh(CacheMode::Revalidate, now));
        assert!(cached.fresh(CacheMode::Immutable, now + Duration::from_secs(1000)));

        headers.clear();
        headers.insert(DATE, "Tue, 14 Nov 2023 22:13:20 GMT".parse()?);
        headers.insert(EXPIRES, "Tue, 14 Nov 2023 22:14:20 GMT".parse()?);
        let (expires, store) = response_policy(&headers, &url, &url, "key", None, now);
        assert_eq!(expires.max_age, Some(60));
        assert_eq!(expires.initial_age, 0);
        assert!(store);

        headers.clear();
        let (refreshed, _) = response_policy(
            &headers,
            &url,
            &url,
            "key",
            Some(&entry),
            now + Duration::from_secs(45),
        );
        assert_eq!(refreshed.max_age, Some(60));
        assert_eq!(refreshed.initial_age, 0);
        headers.insert(CACHE_CONTROL, "no-cache, max-age=300".parse()?);
        let (stale, _) = response_policy(&headers, &url, &url, "key", None, now);
        assert_eq!(stale.max_age, Some(0));
        assert!(stale.must_revalidate);
        headers.insert(CACHE_CONTROL, "private".parse()?);
        assert!(!response_policy(&headers, &url, &url, "key", None, now).1);
        headers.insert(CACHE_CONTROL, "no-store".parse()?);
        assert!(!response_policy(&headers, &url, &url, "key", None, now).1);
        headers.clear();
        headers.insert(VARY, "*".parse()?);
        assert!(!response_policy(&headers, &url, &url, "key", None, now).1);
        Ok(())
    }

    #[test]
    fn public_cache_keys_isolate_headers_and_exclude_private_requests() -> Result<()> {
        let client = Client::new();
        let url = "https://example.test/catalog.json";
        let identity = |request: RequestBuilder| {
            public_identity(Family::CurseForge, &request.build().unwrap())
        };
        let first = identity(client.get(url).header("x-api-key", "fixture-one")).unwrap();
        let second = identity(client.get(url).header("x-api-key", "fixture-two")).unwrap();
        assert_ne!(first, second);
        assert!(!first.contains("fixture-one"));
        assert_ne!(
            identity(client.get(url).header("accept", "image/png")),
            identity(client.get(url).header("accept", "application/json"))
        );
        assert!(identity(client.post(url)).is_none());
        assert!(identity(client.get(url).bearer_auth("synthetic-token")).is_none());
        assert!(identity(client.get(url).header("cookie", "session=fixture")).is_none());
        assert!(identity(client.get(format!("{url}?access_token=fixture"))).is_none());
        Ok(())
    }

    #[test]
    fn public_responses_survive_reopening_and_no_store_discards_the_entry() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let url = Url::parse(&format!("http://{}/catalog", listener.local_addr()?))?;
        let server = thread::spawn(move || -> Result<()> {
            for (conditional, status, extra, body) in [
                (
                    false,
                    "200 OK",
                    "ETag: \"first\"\r\nCache-Control: max-age=600\r\n",
                    "1",
                ),
                (true, "304 Not Modified", "", ""),
                (true, "200 OK", "Cache-Control: no-store\r\n", "2"),
                (false, "200 OK", "Cache-Control: max-age=600\r\n", "3"),
            ] {
                let (mut stream, _) = listener.accept()?;
                stream.set_read_timeout(Some(Duration::from_secs(4)))?;
                let mut reader = BufReader::new(&mut stream);
                let mut request = String::new();
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line)? == 0 || line == "\r\n" {
                        break;
                    }
                    request.push_str(&line.to_ascii_lowercase());
                }
                assert_eq!(request.contains("if-none-match: \"first\""), conditional);
                write!(
                    stream,
                    "HTTP/1.1 {status}\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )?;
            }
            Ok(())
        });
        let request = |mode| -> Result<u32> {
            let client = Client::builder()
                .no_proxy()
                .timeout(Duration::from_secs(4))
                .build()?;
            request_in(
                Some(directory.path()),
                Family::Modrinth,
                client.get(url.clone()),
                128,
                mode,
                None,
                success,
                |bytes| Ok(serde_json::from_slice(bytes)?),
            )
        };
        assert_eq!(request(CATALOG_MODE)?, 1);
        assert_eq!(request(CATALOG_MODE)?, 1);
        assert_eq!(request(CacheMode::Offline)?, 1);
        assert_eq!(request(CacheMode::Revalidate)?, 1);
        assert_eq!(request(CATALOG_MODE)?, 1);
        assert_eq!(request(CacheMode::Revalidate)?, 2);
        assert!(request(CacheMode::Offline).is_err());
        assert_eq!(request(CATALOG_MODE)?, 3);
        server.join().expect("HTTP fixture")?;
        assert_eq!(request(CacheMode::Offline)?, 3);
        Ok(())
    }

    #[test]
    fn a_missing_file_during_revalidation_is_downloaded_again() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("catalog.json");
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let url = Url::parse(&format!("http://{}/catalog.json", listener.local_addr()?))?;
        let server_path = path.clone();
        let server = thread::spawn(move || -> Result<()> {
            for (round, (status, extra, body)) in [
                (
                    "200 OK",
                    "ETag: \"first\"\r\nCache-Control: max-age=0\r\n",
                    "1",
                ),
                ("304 Not Modified", "", ""),
                ("200 OK", "ETag: \"second\"\r\n", "2"),
            ]
            .into_iter()
            .enumerate()
            {
                let (mut stream, _) = listener.accept()?;
                stream.set_read_timeout(Some(Duration::from_secs(4)))?;
                let mut reader = BufReader::new(&mut stream);
                let mut request = String::new();
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line)? == 0 || line == "\r\n" {
                        break;
                    }
                    request.push_str(&line.to_ascii_lowercase());
                }
                assert_eq!(request.contains("if-none-match:"), round == 1);
                if round == 1 {
                    fs::remove_file(&server_path)?;
                }
                write!(
                    stream,
                    "HTTP/1.1 {status}\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )?;
            }
            Ok(())
        });
        let client = Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(4))
            .build()?;
        let request = || {
            get(&client, &url, &path, 128, CATALOG_MODE, None, |bytes| {
                Ok(serde_json::from_slice::<u32>(bytes)?)
            })
        };
        assert_eq!(request()?, 1);
        assert_eq!(request()?, 2);
        server.join().expect("HTTP fixture")?;
        assert_eq!(fs::read(path)?, b"2");
        Ok(())
    }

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
