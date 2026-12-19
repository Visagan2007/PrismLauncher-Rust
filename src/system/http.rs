//! Centralized HTTP client pooling, proxy validation, timeout configuration,
//! and bounded response reading.

use std::collections::VecDeque;
use std::error::Error as StdError;
use std::fmt;
use std::io::{self, BufWriter, Read, Write};
use std::net::Ipv6Addr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex, RwLock};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use chrono::{DateTime, FixedOffset, NaiveDateTime, Utc};
use md5::{Digest as _, Md5};
use reqwest::Url;
use reqwest::blocking::{Client, ClientBuilder, Response};
use sha1::Sha1;
use sha2::{Sha256, Sha512};

use crate::system::progress::{
    FailedTransferInfo, RetryDecision, TaskProgress, TaskStepHandle, truncate_url_human_friendly,
};

const DEFAULT_TIMEOUT_SECS: u64 = 15;
const MIN_TIMEOUT_SECS: u64 = 1;
const MAX_TIMEOUT_SECS: u64 = 600;
const MAX_CONNECT_TIMEOUT_SECS: u64 = 15;
const MAX_PREALLOC_BYTES: u64 = 1024 * 1024;
const READ_CHUNK_SIZE: usize = 16 * 1024;
const DOWNLOAD_WRITE_BUFFER_SIZE: usize = 128 * 1024;
pub(crate) const DEFAULT_DOWNLOAD_WORKERS: usize = 6;
const DEFAULT_RETRY_LIMIT: u32 = 2;
const MIN_CONCURRENT_DOWNLOADS: u32 = 1;
const MAX_CONCURRENT_DOWNLOADS: u32 = 50;
const MAX_RATE_LIMIT_RETRIES: u32 = 4;
const MAX_RATE_LIMIT_DELAY_SECS: u64 = 60;
const FIRST_RATE_LIMIT_DELAY_SECS: u64 = 10;

pub(crate) use super::task_batch::run_batch as download_batch;

/// Launcher proxy mode matching upstream Prism Launcher settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProxyMode {
    System,
    None,
    Http,
    Socks5,
}

/// Global HTTP client configuration derived from launcher preferences.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpConfig {
    pub proxy_mode: ProxyMode,
    pub proxy_addr: String,
    pub proxy_port: u16,
    pub proxy_user: String,
    pub proxy_pass: String,
    pub timeout_secs: u64,
    pub user_agent: Option<reqwest::header::HeaderValue>,
    pub retry_limit: u32,
    pub concurrent_downloads: u32,
    pub(crate) concurrent_tasks: u32,
    pub(crate) download_servers: super::download_servers::DownloadServers,
}

impl Default for HttpConfig {
    fn default() -> Self {
        Self {
            proxy_mode: ProxyMode::None,
            proxy_addr: String::new(),
            proxy_port: 0,
            proxy_user: String::new(),
            proxy_pass: String::new(),
            timeout_secs: DEFAULT_TIMEOUT_SECS,
            retry_limit: DEFAULT_RETRY_LIMIT,
            concurrent_downloads: DEFAULT_DOWNLOAD_WORKERS as u32,
            concurrent_tasks: super::task_batch::DEFAULT_TASK_LIMIT,
            user_agent: None,
            download_servers: Default::default(),
        }
    }
}

impl HttpConfig {
    /// Builds an [`HttpConfig`] from persisted launcher preference values.
    pub fn from_settings(
        proxy_type: &str,
        addr: &str,
        port: u16,
        user: &str,
        pass: &str,
        timeout_secs: u32,
    ) -> Self {
        let trimmed_type = proxy_type.trim();
        let proxy_mode = if trimmed_type.is_empty() || trimmed_type.eq_ignore_ascii_case("none") {
            ProxyMode::None
        } else if trimmed_type.eq_ignore_ascii_case("http") {
            ProxyMode::Http
        } else if trimmed_type.eq_ignore_ascii_case("socks5") {
            ProxyMode::Socks5
        } else {
            ProxyMode::System
        };
        Self {
            proxy_mode,
            proxy_addr: addr.trim().to_owned(),
            proxy_port: port,
            proxy_user: user.to_owned(),
            proxy_pass: pass.to_owned(),
            timeout_secs: u64::from(timeout_secs).clamp(MIN_TIMEOUT_SECS, MAX_TIMEOUT_SECS),
            retry_limit: DEFAULT_RETRY_LIMIT,
            concurrent_downloads: DEFAULT_DOWNLOAD_WORKERS as u32,
            concurrent_tasks: super::task_batch::DEFAULT_TASK_LIMIT,
            user_agent: None,
            download_servers: Default::default(),
        }
    }

    /// Sets the configured retry limit and clamped concurrent download worker count.
    pub fn with_transfer_limits(mut self, retry_limit: u32, concurrent_downloads: u32) -> Self {
        self.retry_limit = retry_limit;
        self.concurrent_downloads =
            concurrent_downloads.clamp(MIN_CONCURRENT_DOWNLOADS, MAX_CONCURRENT_DOWNLOADS);
        self
    }

    pub(crate) fn with_user_agent(mut self, user_agent: &str) -> Self {
        let value = user_agent.trim().replace("$LAUNCHER_VER", crate::build_config::APP_VERSION);
        self.user_agent = (!value.is_empty())
            .then(|| reqwest::header::HeaderValue::from_str(&value).ok())
            .flatten();
        self
    }

    fn transport_matches(&self, other: &Self) -> bool {
        self.proxy_mode == other.proxy_mode
            && self.proxy_addr == other.proxy_addr
            && self.proxy_port == other.proxy_port
            && self.proxy_user == other.proxy_user
            && self.proxy_pass == other.proxy_pass
            && self.timeout_secs == other.timeout_secs
            && self.user_agent == other.user_agent
    }

    fn limits_match(&self, other: &Self) -> bool {
        self.retry_limit == other.retry_limit
            && self.concurrent_downloads == other.concurrent_downloads
            && self.concurrent_tasks == other.concurrent_tasks
    }
}

static POOL: LazyLock<RwLock<HttpPool>> =
    LazyLock::new(|| RwLock::new(HttpPool::new(HttpConfig::default())));

fn read_pool() -> std::sync::RwLockReadGuard<'static, HttpPool> {
    POOL.read().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn write_pool() -> std::sync::RwLockWriteGuard<'static, HttpPool> {
    POOL.write()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Updates the process-wide HTTP configuration and invalidates pooled clients when transport settings change.
pub fn configure(config: HttpConfig) {
    #[cfg(test)]
    let _owner_guard = {
        let owner_guard = tests::GLOBAL_CONFIG_OWNER
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if config == HttpConfig::default()
            && owner_guard.is_some_and(|owner| owner != thread::current().id())
        {
            return;
        }
        owner_guard
    };
    write_pool().configure(config);
}

#[cfg(test)]
pub(crate) use tests::{HttpConfigTestGuard, test_config_guard};

/// Returns the generation counter for the active HTTP configuration.
pub(crate) fn config_generation() -> u64 {
    read_pool().generation
}

pub(crate) fn download_servers() -> super::download_servers::DownloadServers {
    read_pool().config.download_servers.clone()
}

/// Returns the configured base HTTP request timeout.
pub(crate) fn configured_timeout() -> Duration {
    Duration::from_secs(read_pool().config.timeout_secs.max(MIN_TIMEOUT_SECS))
}

/// Returns the configured automatic batch retry limit (`NetworkRetryLimit`).
pub(crate) fn configured_retry_limit() -> u32 {
    read_pool().config.retry_limit
}

/// Returns the configured concurrent download worker count, clamped to `1..=50`.
pub(crate) fn configured_concurrent_downloads() -> usize {
    (read_pool().config.concurrent_downloads as usize).clamp(
        MIN_CONCURRENT_DOWNLOADS as usize,
        MAX_CONCURRENT_DOWNLOADS as usize,
    )
}

pub(crate) fn configured_task_limit() -> usize {
    read_pool().config.concurrent_tasks.clamp(1, super::task_batch::MAX_TASK_LIMIT) as usize
}

/// Returns a pooled blocking HTTP client for API metadata requests.
pub fn api_client() -> Result<Client> {
    {
        let pool = read_pool();
        if let Some(client) = &pool.api {
            return Ok(client.clone());
        }
    }
    write_pool().api_client()
}

/// Returns a pooled blocking HTTP client for artwork and asset downloads.
pub fn asset_client() -> Result<Client> {
    {
        let pool = read_pool();
        if let Some(client) = &pool.asset {
            return Ok(client.clone());
        }
    }
    write_pool().asset_client()
}

/// Builds a non-pooled blocking HTTP client with the specified inactivity timeout.
pub fn streaming_client(timeout: Duration) -> Result<Client> {
    client_builder(timeout)?
        .build()
        .context("Initialize streaming HTTP client")
}

/// Creates a preconfigured [`ClientBuilder`] using the centralized User-Agent, timeout, and proxy settings.
pub fn client_builder(timeout: Duration) -> Result<ClientBuilder> {
    read_pool().client_builder(timeout)
}

/// Configures a blocking file-download client with the current inactivity timeout.
/// Leave `RequestBuilder::timeout` unset so an active download has no whole-body deadline.
pub(crate) fn download_client_builder() -> Result<ClientBuilder> {
    let pool = read_pool();
    pool.client_builder(Duration::from_secs(pool.config.timeout_secs))
}

/// Returns a direct, non-proxied [`ClientBuilder`] for local loopback mock servers in unit tests.
#[cfg(test)]
pub(crate) fn direct_test_client_builder(timeout: Duration) -> ClientBuilder {
    HttpPool::new(HttpConfig {
        proxy_mode: ProxyMode::None,
        ..Default::default()
    })
    .client_builder(timeout)
    .expect("direct test client builder")
}

/// Returns a direct, non-proxied HTTP client for local loopback mock servers in unit tests.
#[cfg(test)]
pub(crate) fn direct_test_client(timeout: Duration) -> Client {
    direct_test_client_builder(timeout)
        .build()
        .expect("direct test client")
}

/// Generation-aware cache for a custom-configured [`Client`] (e.g., custom redirect policy)
/// that automatically rebuilds whenever [`configure`] changes the active [`HttpConfig`].
pub(crate) struct DynamicClientCache {
    entry: Mutex<Option<(u64, Arc<Client>)>>,
}

impl DynamicClientCache {
    pub(crate) const fn new() -> Self {
        Self {
            entry: Mutex::new(None),
        }
    }

    pub(crate) fn get_or_init(&self, build: impl FnOnce() -> Result<Client>) -> Result<Arc<Client>> {
        self.get_or_init_with_generation(config_generation, build)
    }

    fn get_or_init_with_generation(
        &self,
        generation_fn: impl Fn() -> u64,
        build: impl FnOnce() -> Result<Client>,
    ) -> Result<Arc<Client>> {
        let mut guard = self
            .entry
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let generation = generation_fn();
        if let Some((cached_gen, client)) = &*guard
            && *cached_gen == generation
        {
            return Ok(Arc::clone(client));
        }
        let client = Arc::new(build()?);
        if generation_fn() == generation {
            *guard = Some((generation, Arc::clone(&client)));
        }
        Ok(client)
    }
}

/// Digest algorithm used for streaming download integrity verification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DigestKind {
    Sha1,
    Sha256,
    Sha512,
    Md5,
}

/// Expected checksum specification verified during [`stream_to_writer`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ExpectedHash<'a> {
    pub kind: DigestKind,
    pub hex: &'a str,
}

enum StreamHasher {
    Sha1(Sha1),
    Sha256(Sha256),
    Sha512(Sha512),
    Md5(Md5),
}

impl StreamHasher {
    fn new(kind: DigestKind) -> Self {
        match kind {
            DigestKind::Sha1 => Self::Sha1(Sha1::new()),
            DigestKind::Sha256 => Self::Sha256(Sha256::new()),
            DigestKind::Sha512 => Self::Sha512(Sha512::new()),
            DigestKind::Md5 => Self::Md5(Md5::new()),
        }
    }

    fn update(&mut self, data: &[u8]) {
        match self {
            Self::Sha1(h) => h.update(data),
            Self::Sha256(h) => h.update(data),
            Self::Sha512(h) => h.update(data),
            Self::Md5(h) => h.update(data),
        }
    }

    fn finalize_hex(self) -> String {
        match self {
            Self::Sha1(h) => format!("{:x}", h.finalize()),
            Self::Sha256(h) => format!("{:x}", h.finalize()),
            Self::Sha512(h) => format!("{:x}", h.finalize()),
            Self::Md5(h) => format!("{:x}", h.finalize()),
        }
    }
}

/// Streams an HTTP response body into `writer` while enforcing `max_bytes`, optional exact size,
/// optional digest verification, cancellation polling, and [`TaskStepHandle`] progress updates.
#[allow(clippy::too_many_arguments)]
pub(crate) fn stream_to_writer<W: Write>(
    response: Response,
    writer: &mut W,
    max_bytes: u64,
    expected_size: Option<u64>,
    expected_hash: Option<ExpectedHash<'_>>,
    cancelled: Option<&AtomicBool>,
    step: Option<&TaskStepHandle>,
) -> Result<u64> {
    let content_length = response.content_length();
    stream_reader_to_writer(
        response,
        content_length,
        writer,
        max_bytes,
        expected_size,
        expected_hash,
        cancelled,
        step,
    )
}

pub(crate) fn buffered_download_writer<W: Write>(file: W, size: Option<u64>) -> BufWriter<W> {
    let max_capacity = DOWNLOAD_WRITE_BUFFER_SIZE as u64;
    let capacity = size.unwrap_or(max_capacity).min(max_capacity) as usize;
    BufWriter::with_capacity(capacity, file)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn stream_to_file<W: Write>(
    response: Response,
    file: &mut W,
    max_bytes: u64,
    expected_size: Option<u64>,
    expected_hash: Option<ExpectedHash<'_>>,
    cancelled: Option<&AtomicBool>,
    step: Option<&TaskStepHandle>,
) -> Result<u64> {
    let size = response.content_length().or(expected_size);
    let mut buffered = buffered_download_writer(file, size);
    let result = stream_to_writer(
        response,
        &mut buffered,
        max_bytes,
        expected_size,
        expected_hash,
        cancelled,
        step,
    )
    .and_then(|written| {
        buffered.flush().map_err(|error| {
            anyhow::anyhow!("Could not write downloaded data ({:?})", error.kind())
        })?;
        check_stream_cancelled(cancelled, step)?;
        Ok(written)
    });
    let _ = buffered.into_parts();
    result
}

/// Reads an HTTP response body up to `limit` bytes while observing optional cancellation.
pub fn read_limited_bytes(
    response: Response,
    limit: u64,
    cancelled: Option<&AtomicBool>,
) -> Result<Vec<u8>> {
    let content_length = response.content_length();
    read_limited_reader(response, content_length, limit, cancelled)
}

fn read_limited_reader(
    reader: impl Read,
    content_length: Option<u64>,
    limit: u64,
    cancelled: Option<&AtomicBool>,
) -> Result<Vec<u8>> {
    check_cancelled(cancelled)?;
    if let Some(len) = content_length {
        ensure!(len <= limit, "Response exceeds the {limit}-byte size limit");
    }
    let capacity = content_length
        .map_or(0, |len| len.min(limit))
        .min(MAX_PREALLOC_BYTES) as usize;
    let mut bytes = Vec::with_capacity(capacity);
    stream_reader_to_writer(
        reader,
        content_length,
        &mut bytes,
        limit,
        None,
        None,
        cancelled,
        None,
    )?;
    Ok(bytes)
}

#[allow(clippy::too_many_arguments)]
fn stream_reader_to_writer<W: Write>(
    mut reader: impl Read,
    content_length: Option<u64>,
    writer: &mut W,
    max_bytes: u64,
    expected_size: Option<u64>,
    expected_hash: Option<ExpectedHash<'_>>,
    cancelled: Option<&AtomicBool>,
    step: Option<&TaskStepHandle>,
) -> Result<u64> {
    check_stream_cancelled(cancelled, step)?;
    if let Some(len) = content_length {
        ensure!(
            len <= max_bytes,
            "Response exceeds the {max_bytes}-byte size limit"
        );
    }

    let total_size = content_length.or(expected_size);
    let mut hasher = expected_hash.map(|h| StreamHasher::new(h.kind));
    let started_at = Instant::now();
    let mut received: u64 = 0;
    let mut chunk = [0_u8; READ_CHUNK_SIZE];

    loop {
        check_stream_cancelled(cancelled, step)?;
        let read = match reader.read(&mut chunk) {
            Ok(0) => break,
            Ok(count) => count,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            // Reduce IO errors to their kind so request or redirect URLs never leak into UI messages.
            Err(error) => bail!("Could not read the HTTP response ({:?})", error.kind()),
        };
        let next_received = received
            .checked_add(read as u64)
            .filter(|&len| len <= max_bytes)
            .ok_or_else(|| anyhow::anyhow!("Response exceeds the {max_bytes}-byte size limit"))?;
        let slice = &chunk[..read];
        writer.write_all(slice).map_err(|error| {
            TransferError::local_failure(None, format!("Could not write downloaded data ({:?})", error.kind()))
        })?;
        if let Some(h) = hasher.as_mut() {
            h.update(slice);
        }
        received = next_received;
        if let Some(step) = step {
            step.record_transfer_progress(received, total_size, started_at.elapsed());
        }
    }

    check_stream_cancelled(cancelled, step)?;
    if let Some(step) = step {
        let final_total = if received > 0 {
            total_size.or(Some(received))
        } else {
            total_size
        };
        step.record_transfer_progress(received, final_total, started_at.elapsed());
    }

    if let Some(expected) = expected_size {
        ensure!(
            received == expected,
            "Downloaded size mismatch: expected {expected} bytes, got {received} bytes"
        );
    }
    if let Some(expected) = expected_hash {
        let actual = hasher.expect("hasher initialized").finalize_hex();
        let expected_hex = expected.hex.trim();
        ensure!(
            actual.eq_ignore_ascii_case(expected_hex),
            "Checksum mismatch: expected {expected_hex}, got {actual}"
        );
    }

    Ok(received)
}

fn check_cancelled(cancelled: Option<&AtomicBool>) -> Result<()> {
    check_stream_cancelled(cancelled, None)
}

fn check_stream_cancelled(
    cancelled: Option<&AtomicBool>,
    step: Option<&TaskStepHandle>,
) -> Result<()> {
    ensure!(
        !cancelled.is_some_and(|flag| flag.load(Ordering::Relaxed))
            && !step.is_some_and(|s| s.is_cancelled()),
        "HTTP request cancelled"
    );
    Ok(())
}

/// Parses an HTTP `Retry-After` header value (delta-seconds or HTTP-date) relative to `now`.
pub(crate) fn parse_retry_after_at(raw: &str, now: DateTime<FixedOffset>) -> Option<u64> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(secs) = trimmed.parse::<u64>() {
        return Some(secs);
    }
    let target = DateTime::parse_from_rfc2822(trimmed)
        .ok()
        .or_else(|| parse_http_date_utc(trimmed))?;
    Some(target.signed_duration_since(now).num_seconds().max(0) as u64)
}

/// Parses an HTTP `Retry-After` header value relative to the current UTC timestamp.
pub(crate) fn parse_retry_after(raw: &str) -> Option<u64> {
    parse_retry_after_at(raw, Utc::now().fixed_offset())
}

pub(crate) fn parse_http_date_utc(raw: &str) -> Option<DateTime<FixedOffset>> {
    const FORMATS: [&str; 4] = [
        "%a, %d %b %Y %H:%M:%S GMT",
        "%A, %d-%b-%y %H:%M:%S GMT",
        "%a %b %e %H:%M:%S %Y",
        "%a %b %d %H:%M:%S %Y",
    ];
    for fmt in FORMATS {
        if let Ok(naive) = NaiveDateTime::parse_from_str(raw, fmt) {
            return Some(DateTime::<Utc>::from_naive_utc_and_offset(naive, Utc).fixed_offset());
        }
    }
    None
}

/// Scrubbed, structured error returned by individual transfer attempts in [`run_download_job`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TransferError {
    pub url_for_display: String,
    pub message: String,
    pub http_status: Option<u16>,
    pub retry_after_secs: Option<u64>,
    pub is_network_offline: bool,
    pub is_cancelled: bool,
    pub permanent_local_failure: bool,
}

impl TransferError {
    /// Formats a URL for display with credentials and fragments stripped.
    pub(crate) fn scrub_url(url: &Url) -> String {
        truncate_url_human_friendly(url, usize::MAX, false)
    }

    pub(crate) fn new(url: Option<&Url>, message: impl Into<String>) -> Self {
        Self {
            url_for_display: url.map(Self::scrub_url).unwrap_or_default(),
            message: message.into(),
            http_status: None,
            retry_after_secs: None,
            is_network_offline: false,
            is_cancelled: false,
            permanent_local_failure: false,
        }
    }

    fn local_failure(url: Option<&Url>, message: impl Into<String>) -> Self {
        Self {
            permanent_local_failure: true,
            ..Self::new(url, message)
        }
    }

    pub(crate) fn cancelled(url: Option<&Url>) -> Self {
        Self {
            url_for_display: url.map(Self::scrub_url).unwrap_or_default(),
            message: "HTTP request cancelled".to_owned(),
            http_status: None,
            retry_after_secs: None,
            is_network_offline: false,
            is_cancelled: true,
            permanent_local_failure: false,
        }
    }

    pub(crate) fn from_http_status(
        url: Option<&Url>,
        status: reqwest::StatusCode,
        retry_after_secs: Option<u64>,
    ) -> Self {
        let code = status.as_u16();
        let message = status.canonical_reason().map_or_else(
            || format!("HTTP {code}"),
            |reason| format!("HTTP {code} {reason}"),
        );
        Self {
            url_for_display: url.map(Self::scrub_url).unwrap_or_default(),
            message,
            http_status: Some(code),
            retry_after_secs,
            is_network_offline: false,
            is_cancelled: false,
            permanent_local_failure: false,
        }
    }

    pub(crate) fn from_reqwest(url: Option<&Url>, err: reqwest::Error) -> Self {
        let clean = err.without_url();
        let http_status = clean.status().map(|s| s.as_u16());
        let is_network_offline = is_reqwest_network_offline(&clean);
        Self {
            url_for_display: url.map(Self::scrub_url).unwrap_or_default(),
            message: format_error_chain(&clean),
            http_status,
            retry_after_secs: None,
            is_network_offline,
            is_cancelled: false,
            permanent_local_failure: false,
        }
    }

    pub(crate) fn from_anyhow(url: Option<&Url>, err: anyhow::Error) -> Self {
        let err = match err.downcast::<Self>() {
            Ok(mut transfer_err) => {
                if transfer_err.url_for_display.is_empty()
                    && let Some(u) = url
                {
                    transfer_err.url_for_display = Self::scrub_url(u);
                }
                return transfer_err;
            }
            Err(other) => other,
        };
        let err = match err.downcast::<reqwest::Error>() {
            Ok(req_err) => return Self::from_reqwest(url, req_err),
            Err(other) => other,
        };
        let message = err.to_string();
        if err.chain().filter_map(|cause| cause.downcast_ref::<io::Error>()).any(|cause| {
            matches!(
                cause.kind(),
                io::ErrorKind::PermissionDenied
                    | io::ErrorKind::AlreadyExists
                    | io::ErrorKind::NotADirectory
                    | io::ErrorKind::IsADirectory
                    | io::ErrorKind::StorageFull
                    | io::ErrorKind::ReadOnlyFilesystem
            )
        }) {
            return Self::local_failure(url, message);
        }
        let is_cancelled = message.eq_ignore_ascii_case("HTTP request cancelled");
        Self {
            url_for_display: url.map(Self::scrub_url).unwrap_or_default(),
            message,
            http_status: None,
            retry_after_secs: None,
            is_network_offline: false,
            is_cancelled,
            permanent_local_failure: false,
        }
    }
}

impl fmt::Display for TransferError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.url_for_display.is_empty() {
            f.write_str(&self.message)
        } else {
            write!(f, "{}: {}", self.url_for_display, self.message)
        }
    }
}

impl StdError for TransferError {}

impl From<reqwest::Error> for TransferError {
    fn from(err: reqwest::Error) -> Self {
        Self::from_reqwest(None, err)
    }
}

impl From<anyhow::Error> for TransferError {
    fn from(err: anyhow::Error) -> Self {
        Self::from_anyhow(None, err)
    }
}

fn scrub_urls_in_text(text: &str) -> String {
    if !text.contains("://") {
        return text.to_owned();
    }
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut cursor = 0usize;

    while let Some(rel_sep) = text[cursor..].find("://") {
        let sep_idx = cursor + rel_sep;
        let mut scheme_start = sep_idx;
        while scheme_start > cursor {
            let prev = bytes[scheme_start - 1];
            if prev.is_ascii_alphanumeric() || matches!(prev, b'+' | b'-' | b'.') {
                scheme_start -= 1;
            } else {
                break;
            }
        }
        if scheme_start == sep_idx || !bytes[scheme_start].is_ascii_alphabetic() {
            out.push_str(&text[cursor..sep_idx + 3]);
            cursor = sep_idx + 3;
            continue;
        }

        let mut url_end = sep_idx + 3;
        while url_end < text.len() {
            let ch = text[url_end..].chars().next().expect("non-empty");
            if ch.is_whitespace() || matches!(ch, ')' | '>' | '"' | '\'' | '`') {
                break;
            }
            url_end += ch.len_utf8();
        }

        let trimmed_punct = text[scheme_start..url_end].trim_end_matches(['.', ',', ';', ':']);
        let parsed_candidate = Url::parse(trimmed_punct).ok().map_or_else(
            || {
                trimmed_punct
                    .strip_suffix(']')
                    .and_then(|s| Url::parse(s).ok().map(|u| (s.len(), u)))
            },
            |u| Some((trimmed_punct.len(), u)),
        );

        if let Some((used_len, parsed)) = parsed_candidate
            && (!parsed.username().is_empty()
                || parsed.password().is_some()
                || parsed.fragment().is_some())
        {
            out.push_str(&text[cursor..scheme_start]);
            out.push_str(&TransferError::scrub_url(&parsed));
            cursor = scheme_start + used_len;
            continue;
        }

        out.push_str(&text[cursor..url_end]);
        cursor = url_end;
    }
    out.push_str(&text[cursor..]);
    out
}

fn format_error_chain(err: &(dyn StdError + 'static)) -> String {
    let mut parts: Vec<String> = Vec::new();
    let mut current: Option<&(dyn StdError + 'static)> = Some(err);
    let mut depth = 0usize;
    while let Some(node) = current {
        if depth >= 32 {
            break;
        }
        depth += 1;
        let scrubbed = scrub_urls_in_text(&node.to_string());
        let trimmed = scrubbed.trim();
        if !trimmed.is_empty()
            && parts
                .last()
                .is_none_or(|prev| prev != trimmed && !prev.ends_with(&format!(": {trimmed}")))
        {
            parts.push(trimmed.to_owned());
        }
        current = node.source();
    }
    parts.join(": ")
}

fn contains_offline_indicator(lower: &str) -> bool {
    const INDICATORS: [&str; 16] = [
        "dns",
        "lookup address",
        "no such host",
        "hostname resolution",
        "network unreachable",
        "network is unreachable",
        "unreachable network",
        "host unreachable",
        "unreachable host",
        "no route to host",
        "network is down",
        "dead network",
        "failed to resolve",
        "temporary failure in name resolution",
        "name or service not known",
        "nodename nor servname",
    ];
    INDICATORS.iter().any(|needle| lower.contains(needle))
}

fn is_error_chain_offline(err: &(dyn StdError + 'static)) -> bool {
    let mut saw_offline_indicator = false;
    let mut current: Option<&(dyn StdError + 'static)> = Some(err);
    let mut depth = 0usize;
    while let Some(node) = current {
        if depth >= 32 {
            break;
        }
        depth += 1;
        if let Some(io_err) = node.downcast_ref::<io::Error>() {
            match io_err.kind() {
                io::ErrorKind::ConnectionRefused
                | io::ErrorKind::ConnectionReset
                | io::ErrorKind::ConnectionAborted
                | io::ErrorKind::TimedOut => return false,
                io::ErrorKind::NetworkUnreachable | io::ErrorKind::HostUnreachable => {
                    saw_offline_indicator = true;
                }
                _ => {}
            }
        }
        if !saw_offline_indicator {
            let lower = node.to_string().to_ascii_lowercase();
            if contains_offline_indicator(&lower) {
                saw_offline_indicator = true;
            }
        }
        current = node.source();
    }
    saw_offline_indicator
}

fn is_reqwest_network_offline(err: &reqwest::Error) -> bool {
    err.is_connect() && !err.is_timeout() && is_error_chain_offline(err)
}

/// Configuration for [`run_download_job`] matching upstream `NetJob` defaults.
#[derive(Debug, Clone, Copy)]
pub(crate) struct DownloadJobOptions<'a> {
    pub job_name: &'a str,
    pub workers: usize,
    pub max_tries: u32,
    pub ask_retry: bool,
}

impl<'a> DownloadJobOptions<'a> {
    /// Creates options populated with the globally configured concurrency and retry limits.
    pub(crate) fn new(job_name: &'a str, ask_retry: bool) -> Self {
        Self {
            job_name,
            workers: configured_concurrent_downloads(),
            max_tries: configured_retry_limit(),
            ask_retry,
        }
    }
}

/// Executes concurrent downloads with HTTP 429 `Retry-After` handling, automatic `NetJob`
/// retries (`1 + max_tries` attempts, skipping 404s), and optional interactive retry prompts.
pub(crate) fn run_download_job<T: Sync>(
    items: &[T],
    options: DownloadJobOptions<'_>,
    progress: Option<&Arc<TaskProgress>>,
    cancelled: &AtomicBool,
    item_url: impl Fn(&T) -> Option<Url> + Sync,
    transfer: impl Fn(&T, &TaskStepHandle, &AtomicBool) -> std::result::Result<(), TransferError> + Sync,
) -> Result<()> {
    if items.is_empty() {
        if let Some(p) = progress {
            p.set_progress(0, Some(0));
            p.set_details("0 out of 0 complete");
        }
        return Ok(());
    }

    let is_cancelled = || -> bool {
        cancelled.load(Ordering::Relaxed) || progress.is_some_and(|p| p.is_cancelled())
    };
    if is_cancelled() {
        bail!("{} cancelled", job_label(options.job_name));
    }

    let total_items = items.len();
    let multi_step = total_items > 1;
    let noop_progress;
    let active_progress = match progress {
        Some(p) => {
            if multi_step || p.is_multi_step() {
                p.set_status_if_empty(options.job_name);
                if !multi_step {
                    p.report_flat_download_count(0, total_items as u64);
                }
            }
            p
        }
        None => {
            noop_progress = TaskProgress::noop();
            &noop_progress
        }
    };

    let group = progress.filter(|_| multi_step)
        .map(|p| p.begin_download_group(job_label(options.job_name), total_items as u64));
    let result = run_download_attempts(
        items, options, active_progress, progress, group.as_ref(), cancelled, multi_step,
        &item_url, &transfer,
    );
    if let Some(group) = group {
        if result.is_ok() {
            group.finish_ok();
        } else {
            group.finish_err();
        }
    }
    result
}

#[allow(clippy::too_many_arguments)]
fn run_download_attempts<T: Sync>(
    items: &[T],
    options: DownloadJobOptions<'_>,
    active_progress: &Arc<TaskProgress>,
    progress: Option<&Arc<TaskProgress>>,
    group: Option<&TaskStepHandle>,
    cancelled: &AtomicBool,
    multi_step: bool,
    item_url: &(impl Fn(&T) -> Option<Url> + Sync),
    transfer: &(impl Fn(&T, &TaskStepHandle, &AtomicBool) -> std::result::Result<(), TransferError> + Sync),
) -> Result<()> {
    let is_cancelled = || cancelled.load(Ordering::Relaxed) || active_progress.is_cancelled();
    let total_items = items.len();
    let succeeded = Mutex::new(0usize);
    let mut failed_map: Vec<Option<TransferError>> = vec![None; total_items];
    let mut pending_indices: Vec<usize> = (0..total_items).collect();
    let mut attempt: u32 = 1;
    let mut current_max_tries = options.max_tries;

    loop {
        if is_cancelled() {
            bail!("{} cancelled", job_label(options.job_name));
        }

        let pass_failures = run_download_pass(
            items,
            pending_indices,
            options.workers,
            active_progress,
            progress,
            group,
            cancelled,
            multi_step,
            &succeeded,
            item_url,
            transfer,
        )?;

        let mut saw_cancel_err = false;
        for (idx, err) in pass_failures {
            if err.is_cancelled {
                saw_cancel_err = true;
            }
            failed_map[idx] = Some(err);
        }

        if saw_cancel_err || is_cancelled() {
            bail!("{} cancelled", job_label(options.job_name));
        }

        let failed_indices: Vec<usize> = failed_map
            .iter()
            .enumerate()
            .filter_map(|(idx, err)| err.as_ref().map(|_| idx))
            .collect();
        if failed_indices.is_empty() {
            return Ok(());
        }

        let auto_retry_indices: Vec<usize> = failed_indices
            .iter()
            .copied()
            .filter(|&idx| {
                failed_map[idx]
                    .as_ref()
                    .is_some_and(|e| e.http_status != Some(404) && !e.permanent_local_failure)
            })
            .collect();

        if attempt <= current_max_tries && !auto_retry_indices.is_empty() {
            attempt += 1;
            for &idx in &auto_retry_indices {
                failed_map[idx] = None;
            }
            pending_indices = auto_retry_indices;
            continue;
        }

        let retryable: Vec<_> = failed_indices.iter().copied().filter(|&idx| {
            failed_map[idx].as_ref().is_some_and(|e| !e.permanent_local_failure)
        }).collect();
        let can_prompt = retryable.iter().any(|&idx| {
            failed_map[idx]
                .as_ref()
                .is_some_and(|e| !e.is_network_offline)
        });

        if options.ask_retry
            && let Some(p) = progress
            && !is_cancelled()
            && can_prompt
        {
            let failed_infos = failed_indices
                .iter()
                .map(|&idx| {
                    let err = failed_map[idx].as_ref().expect("failed entry");
                    let url = if !err.url_for_display.is_empty() {
                        err.url_for_display.clone()
                    } else {
                        item_url(&items[idx])
                            .map(|u| TransferError::scrub_url(&u))
                            .unwrap_or_default()
                    };
                    FailedTransferInfo {
                        url,
                        error: err.message.clone(),
                    }
                })
                .collect();

            match p.prompt_retry(options.job_name, attempt, total_items, failed_infos) {
                RetryDecision::Retry => {
                    current_max_tries += 1;
                    attempt += 1;
                    for &idx in &retryable {
                        failed_map[idx] = None;
                    }
                    pending_indices = retryable;
                    continue;
                }
                RetryDecision::Abort | RetryDecision::Pending => {
                    if is_cancelled() {
                        bail!("{} cancelled", job_label(options.job_name));
                    }
                    return Err(summarize_failed_transfers(
                        options.job_name,
                        total_items,
                        &failed_indices,
                        &failed_map,
                    ));
                }
            }
        }

        return Err(summarize_failed_transfers(
            options.job_name,
            total_items,
            &failed_indices,
            &failed_map,
        ));
    }
}

fn job_label(job_name: &str) -> &str {
    if job_name.trim().is_empty() {
        "Download job"
    } else {
        job_name
    }
}

#[allow(clippy::too_many_arguments)]
fn run_download_pass<T: Sync>(
    items: &[T],
    pending_indices: Vec<usize>,
    workers: usize,
    active_progress: &Arc<TaskProgress>,
    progress: Option<&Arc<TaskProgress>>,
    group: Option<&TaskStepHandle>,
    cancelled: &AtomicBool,
    multi_step: bool,
    succeeded: &Mutex<usize>,
    item_url: &(impl Fn(&T) -> Option<Url> + Sync),
    transfer: &(impl Fn(&T, &TaskStepHandle, &AtomicBool) -> std::result::Result<(), TransferError>
          + Sync),
) -> Result<Vec<(usize, TransferError)>> {
    let total_items = items.len();
    let worker_count = workers
        .clamp(
            MIN_CONCURRENT_DOWNLOADS as usize,
            MAX_CONCURRENT_DOWNLOADS as usize,
        )
        .min(pending_indices.len());
    let queue = Mutex::new(VecDeque::from(pending_indices));

    thread::scope(|scope| {
        let mut handles = Vec::with_capacity(worker_count);
        for _ in 0..worker_count {
            let queue = &queue;
            handles.push(scope.spawn(move || {
                let mut worker_failures = Vec::new();
                loop {
                    if cancelled.load(Ordering::Relaxed)
                        || progress.is_some_and(|p| p.is_cancelled())
                    {
                        break;
                    }
                    let next_idx = {
                        let mut guard = queue.lock().unwrap_or_else(|e| e.into_inner());
                        guard.pop_front()
                    };
                    let Some(idx) = next_idx else {
                        break;
                    };
                    if cancelled.load(Ordering::Relaxed) || active_progress.is_cancelled() {
                        break;
                    }
                    let item = &items[idx];
                    let url = item_url(item);
                    let initial_status = url
                        .as_ref()
                        .map(|u| {
                            format!("Requesting {}", truncate_url_human_friendly(u, 80, true))
                        })
                        .unwrap_or_default();
                    let step = match group {
                        Some(parent) => parent.begin_child(&initial_status),
                        None => active_progress.begin_step_with_mode(
                            &initial_status,
                            multi_step || active_progress.is_multi_step(),
                        ),
                    };

                    let outcome = execute_item_with_rate_limit(
                        item,
                        url.as_ref(),
                        &initial_status,
                        &step,
                        progress,
                        cancelled,
                        transfer,
                    );
                    match outcome {
                        Ok(()) => {
                            step.finish_ok();
                            let mut done_guard = succeeded.lock().unwrap_or_else(|e| e.into_inner());
                            *done_guard += 1;
                            let done = *done_guard;
                            if let Some(parent) = group {
                                parent.report_download_count(done as u64, total_items as u64);
                            } else if let Some(p) = progress
                                && (multi_step || p.is_multi_step())
                            {
                                p.report_flat_download_count(done as u64, total_items as u64);
                            }
                        }
                        Err(err) => {
                            step.finish_err();
                            worker_failures.push((idx, err));
                        }
                    }
                }
                worker_failures
            }));
        }

        let mut all_failures = Vec::new();
        for handle in handles {
            let worker_failures = handle
                .join()
                .map_err(|_| anyhow::anyhow!("Download worker panicked"))?;
            all_failures.extend(worker_failures);
        }
        Ok(all_failures)
    })
}

fn execute_item_with_rate_limit<T>(
    item: &T,
    url: Option<&Url>,
    initial_status: &str,
    step: &TaskStepHandle,
    progress: Option<&Arc<TaskProgress>>,
    cancelled: &AtomicBool,
    transfer: &(impl Fn(&T, &TaskStepHandle, &AtomicBool) -> std::result::Result<(), TransferError>
          + Sync),
) -> std::result::Result<(), TransferError> {
    let mut rate_limit_retries = 0u32;
    loop {
        if cancelled.load(Ordering::Relaxed) || progress.is_some_and(|p| p.is_cancelled()) {
            return Err(TransferError::cancelled(url));
        }
        match transfer(item, step, cancelled) {
            Ok(()) => return Ok(()),
            Err(mut err) => {
                if err.url_for_display.is_empty()
                    && let Some(u) = url
                {
                    err.url_for_display = TransferError::scrub_url(u);
                }
                if err.is_cancelled
                    || cancelled.load(Ordering::Relaxed)
                    || progress.is_some_and(|p| p.is_cancelled())
                {
                    err.is_cancelled = true;
                    return Err(err);
                }
                if err.http_status != Some(429) || rate_limit_retries >= MAX_RATE_LIMIT_RETRIES {
                    return Err(err);
                }
                let delay = err.retry_after_secs.unwrap_or_else(|| {
                    (FIRST_RATE_LIMIT_DELAY_SECS << rate_limit_retries).min(MAX_RATE_LIMIT_DELAY_SECS)
                });
                if delay > MAX_RATE_LIMIT_DELAY_SECS {
                    return Err(err);
                }
                rate_limit_retries += 1;
                if !wait_rate_limit_delay(step, delay, cancelled, progress) {
                    return Err(TransferError::cancelled(url));
                }
                if !initial_status.is_empty() {
                    step.set_status(initial_status.to_owned());
                }
            }
        }
    }
}

fn wait_rate_limit_delay(
    step: &TaskStepHandle,
    delay_secs: u64,
    cancelled: &AtomicBool,
    progress: Option<&Arc<TaskProgress>>,
) -> bool {
    if delay_secs == 0 {
        return !(cancelled.load(Ordering::Relaxed) || progress.is_some_and(|p| p.is_cancelled()));
    }
    let total_wait = Duration::from_secs(delay_secs);
    let wait_start = Instant::now();
    let mut last_shown_secs = u64::MAX;
    loop {
        if cancelled.load(Ordering::Relaxed) || progress.is_some_and(|p| p.is_cancelled()) {
            return false;
        }
        let elapsed = wait_start.elapsed();
        if elapsed >= total_wait {
            return true;
        }
        let remaining = total_wait - elapsed;
        let rem_secs = remaining.as_millis().div_ceil(1000) as u64;
        if rem_secs != last_shown_secs && rem_secs > 0 {
            last_shown_secs = rem_secs;
            let status = if rem_secs == 1 {
                "Rate Limited: Waiting 1 second".to_owned()
            } else {
                format!("Rate Limited: Waiting {rem_secs} seconds")
            };
            step.set_status(status);
        }
        thread::sleep(remaining.min(Duration::from_millis(100)));
    }
}

fn summarize_failed_transfers(
    job_name: &str,
    total_items: usize,
    failed_indices: &[usize],
    failed_map: &[Option<TransferError>],
) -> anyhow::Error {
    let label = job_label(job_name);
    let first = failed_indices
        .first()
        .and_then(|&idx| failed_map[idx].as_ref());
    match (failed_indices.len(), first) {
        (1, Some(err)) => anyhow::anyhow!("{label} failed: {err}"),
        (count, Some(err)) => anyhow::anyhow!(
            "{label} failed ({count}/{total_items} requests failed); first error: {err}"
        ),
        _ => anyhow::anyhow!("{label} failed"),
    }
}

struct HttpPool {
    config: HttpConfig,
    generation: u64,
    api: Option<Client>,
    asset: Option<Client>,
    #[cfg(test)]
    api_builds: usize,
    #[cfg(test)]
    asset_builds: usize,
}

impl HttpPool {
    fn new(config: HttpConfig) -> Self {
        Self {
            config,
            generation: 0,
            api: None,
            asset: None,
            #[cfg(test)]
            api_builds: 0,
            #[cfg(test)]
            asset_builds: 0,
        }
    }

    fn configure(&mut self, config: HttpConfig) {
        let transport_changed = !self.config.transport_matches(&config);
        let limit_changed = !self.config.limits_match(&config);
        if !transport_changed && !limit_changed && self.config.download_servers == config.download_servers {
            return;
        }
        self.config = config;
        if transport_changed {
            self.generation = self.generation.wrapping_add(1);
            self.api = None;
            self.asset = None;
        }
    }

    fn api_client(&mut self) -> Result<Client> {
        if let Some(client) = &self.api {
            return Ok(client.clone());
        }
        let timeout = Duration::from_secs(self.config.timeout_secs.max(MIN_TIMEOUT_SECS));
        let client = self
            .client_builder(timeout)?
            .redirect(no_https_downgrade())
            .build()
            .context("Initialize pooled API HTTP client")?;
        #[cfg(test)]
        {
            self.api_builds += 1;
        }
        self.api = Some(client.clone());
        Ok(client)
    }

    fn asset_client(&mut self) -> Result<Client> {
        if let Some(client) = &self.asset {
            return Ok(client.clone());
        }
        let timeout = Duration::from_secs(self.config.timeout_secs);
        let client = self
            .client_builder(timeout)?
            .build()
            .context("Initialize pooled asset HTTP client")?;
        #[cfg(test)]
        {
            self.asset_builds += 1;
        }
        self.asset = Some(client.clone());
        Ok(client)
    }

    fn client_builder(&self, timeout: Duration) -> Result<ClientBuilder> {
        let timeout = timeout.max(Duration::from_secs(MIN_TIMEOUT_SECS));
        let connect_timeout = timeout.min(Duration::from_secs(MAX_CONNECT_TIMEOUT_SECS));
        let mut builder = Client::builder()
            .user_agent(self.config.user_agent.clone().unwrap_or_else(|| {
                reqwest::header::HeaderValue::from_str(crate::build_config::user_agent())
                    .expect("valid built-in User-Agent")
            }))
            .connect_timeout(connect_timeout)
            .timeout(timeout);

        match self.config.proxy_mode {
            ProxyMode::System => {}
            ProxyMode::None => {
                builder = builder.no_proxy();
            }
            ProxyMode::Http | ProxyMode::Socks5 => {
                let proxy = build_configured_proxy(&self.config)?;
                builder = builder.proxy(proxy);
            }
        }

        Ok(builder)
    }
}

fn no_https_downgrade() -> reqwest::redirect::Policy {
    let default = reqwest::redirect::Policy::default();
    reqwest::redirect::Policy::custom(move |attempt| {
        if attempt.url().scheme() != "https"
            && attempt.previous().last().is_some_and(|url| url.scheme() == "https")
        {
            attempt.error("HTTPS redirect to an insecure URL")
        } else {
            default.redirect(attempt)
        }
    })
}

fn build_configured_proxy(config: &HttpConfig) -> Result<reqwest::Proxy> {
    let (scheme, label) = if config.proxy_mode == ProxyMode::Socks5 {
        ("socks5h", "SOCKS5")
    } else {
        ("http", "HTTP")
    };
    let host = config.proxy_addr.trim();
    ensure!(!host.is_empty(), "{label} proxy address cannot be empty");
    ensure!(
        !host.chars().any(char::is_whitespace)
            && !host.chars().any(char::is_control)
            && !host.contains(['@', '/', '\\', '?', '#']),
        "{label} proxy address contains invalid characters"
    );

    let formatted_host = if host.parse::<Ipv6Addr>().is_ok() {
        format!("[{host}]")
    } else if host.starts_with('[') && host.ends_with(']') {
        let inner = &host[1..host.len() - 1];
        ensure!(
            inner.parse::<Ipv6Addr>().is_ok(),
            "{label} proxy IPv6 address is invalid"
        );
        host.to_owned()
    } else {
        ensure!(
            !host.contains(':'),
            "{label} proxy address must be a host or IP without a scheme or port"
        );
        host.to_owned()
    };

    let url_str = if config.proxy_port == 0 {
        format!("{scheme}://{formatted_host}")
    } else {
        format!("{scheme}://{formatted_host}:{}", config.proxy_port)
    };
    let parsed = reqwest::Url::parse(&url_str)
        .with_context(|| format!("Invalid {label} proxy URL '{url_str}'"))?;
    ensure!(
        parsed.scheme() == scheme
            && parsed.has_host()
            && parsed.username().is_empty()
            && parsed.password().is_none()
            && matches!(parsed.path(), "" | "/")
            && parsed.query().is_none()
            && parsed.fragment().is_none()
            && (config.proxy_port != 0 || parsed.port().is_none()),
        "Invalid {label} proxy address '{host}'"
    );

    let mut proxy = reqwest::Proxy::all(parsed).with_context(|| format!("Configure {label} proxy"))?;
    if !config.proxy_user.trim().is_empty() {
        proxy = proxy.basic_auth(&config.proxy_user, &config.proxy_pass);
    }
    Ok(proxy)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::sync::{atomic::AtomicUsize, mpsc};

    static GLOBAL_CONFIG_LOCK: Mutex<()> = Mutex::new(());
    pub(super) static GLOBAL_CONFIG_OWNER: Mutex<Option<thread::ThreadId>> = Mutex::new(None);

    struct ResetHttpGuard;
    impl Drop for ResetHttpGuard {
        fn drop(&mut self) {
            configure(HttpConfig::default());
            *GLOBAL_CONFIG_OWNER
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = None;
        }
    }

    pub(crate) struct HttpConfigTestGuard {
        // Drop _reset before _lock so POOL resets while GLOBAL_CONFIG_LOCK is still held.
        _reset: ResetHttpGuard,
        _lock: std::sync::MutexGuard<'static, ()>,
    }

    pub(crate) fn test_config_guard() -> HttpConfigTestGuard {
        let lock = GLOBAL_CONFIG_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        *GLOBAL_CONFIG_OWNER
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(thread::current().id());
        HttpConfigTestGuard {
            _reset: ResetHttpGuard,
            _lock: lock,
        }
    }

    #[test]
    fn download_batch_overlaps_transfers_and_reports_progress_on_the_caller() -> Result<()> {
        let caller = thread::current().id();
        let first_pair = (Mutex::new(0), std::sync::Condvar::new());
        let active = AtomicUsize::new(0);
        let peak = AtomicUsize::new(0);
        let mut progress = Vec::new();
        download_batch(
            &[0, 1, 2, 3],
            2,
            |index| {
                let running = active.fetch_add(1, Ordering::Relaxed) + 1;
                peak.fetch_max(running, Ordering::Relaxed);
                if *index < 2 {
                    let (arrivals, wake) = &first_pair;
                    let mut arrivals = arrivals.lock().unwrap();
                    *arrivals += 1;
                    wake.notify_all();
                    let (arrivals, _) = wake
                        .wait_timeout_while(arrivals, Duration::from_secs(5), |count| *count < 2)
                        .unwrap();
                    ensure!(*arrivals == 2, "Two transfers must be active at once");
                }
                active.fetch_sub(1, Ordering::Relaxed);
                Ok(())
            },
            |completed| {
                assert_eq!(thread::current().id(), caller);
                progress.push(completed);
            },
        )?;
        assert_eq!(peak.load(Ordering::Relaxed), 2);
        assert_eq!(progress, [1, 2, 3, 4]);
        Ok(())
    }

    #[test]
    fn socks5_proxy_resolves_the_destination_through_the_proxy_with_optional_auth() -> Result<()> {
        for (user, password) in [("", ""), ("fixture-user", "p@ss:word")] {
            let listener = TcpListener::bind("127.0.0.1:0")?;
            let client = HttpPool::new(HttpConfig {
                proxy_mode: ProxyMode::Socks5,
                proxy_addr: "127.0.0.1".into(),
                proxy_port: listener.local_addr()?.port(),
                proxy_user: user.into(),
                proxy_pass: password.into(),
                timeout_secs: 2,
                ..Default::default()
            }).api_client()?;
            let worker = thread::spawn(move || -> Result<()> {
                let (mut stream, _) = listener.accept()?;
                stream.set_read_timeout(Some(Duration::from_secs(2)))?;
                let mut header = [0; 2];
                stream.read_exact(&mut header)?;
                assert_eq!(header[0], 5);
                let mut methods = vec![0; usize::from(header[1])];
                stream.read_exact(&mut methods)?;
                let method = if user.is_empty() { 0 } else { 2 };
                assert!(methods.contains(&method));
                stream.write_all(&[5, method])?;
                if method == 2 {
                    stream.read_exact(&mut header)?;
                    assert_eq!(header[0], 1);
                    let mut username = vec![0; usize::from(header[1])];
                    stream.read_exact(&mut username)?;
                    let mut length = [0];
                    stream.read_exact(&mut length)?;
                    let mut received_password = vec![0; usize::from(length[0])];
                    stream.read_exact(&mut received_password)?;
                    assert_eq!(username, user.as_bytes());
                    assert_eq!(received_password, password.as_bytes());
                    stream.write_all(&[1, 0])?;
                }
                let mut request = [0; 5];
                stream.read_exact(&mut request)?;
                assert_eq!(&request[..4], &[5, 1, 0, 3]);
                let mut host = vec![0; usize::from(request[4])];
                stream.read_exact(&mut host)?;
                stream.read_exact(&mut header)?;
                assert_eq!(host, b"fixture.invalid");
                assert_eq!(u16::from_be_bytes(header), 80);
                stream.write_all(&[5, 0, 0, 1, 127, 0, 0, 1, 0, 80])?;

                let mut reader = BufReader::new(&mut stream);
                let mut line = String::new();
                reader.read_line(&mut line)?;
                assert_eq!(line.trim_end(), "GET /through-proxy HTTP/1.1");
                line.clear();
                while reader.read_line(&mut line)? > 0 && line != "\r\n" {
                    line.clear();
                }
                stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 7\r\nConnection: close\r\n\r\nproxied")?;
                Ok(())
            });
            let response = client.get("http://fixture.invalid/through-proxy").send()?.text()?;
            worker.join().expect("SOCKS5 fixture")?;
            assert_eq!(response, "proxied");
        }
        Ok(())
    }

    #[test]
    fn http_proxy_validates_host_and_builds_with_optional_auth() {
        for empty_host in ["", "   "] {
            let pool = HttpPool::new(HttpConfig {
                proxy_mode: ProxyMode::Http,
                proxy_addr: empty_host.into(),
                proxy_port: 8080,
                ..Default::default()
            });
            assert!(pool.client_builder(Duration::from_secs(15)).is_err());
        }

        for invalid_host in [
            "bad host",
            "http://127.0.0.1",
            "user@127.0.0.1",
            "@127.0.0.1",
            "127.0.0.1/",
            "127.0.0.1/path",
            "127.0.0.1\\path",
            "127.0.0.1?q=1",
            "127.0.0.1#frag",
            "proxy:8080",
            "[not-ipv6]",
        ] {
            for port in [8080, 0] {
                let pool = HttpPool::new(HttpConfig {
                    proxy_mode: ProxyMode::Http,
                    proxy_addr: invalid_host.into(),
                    proxy_port: port,
                    ..Default::default()
                });
                assert!(
                    pool.client_builder(Duration::from_secs(15)).is_err(),
                    "expected invalid host '{invalid_host}' on port {port} to fail"
                );
            }
        }

        let pool = HttpPool::new(HttpConfig {
            proxy_mode: ProxyMode::Http,
            proxy_addr: "127.0.0.1".into(),
            proxy_port: 8080,
            ..Default::default()
        });
        assert!(
            pool.client_builder(Duration::from_secs(15))
                .unwrap()
                .build()
                .is_ok()
        );

        for (addr, port) in [("::1", 3128), ("[::1]", 3128), ("proxy.example.com", 0)] {
            let pool = HttpPool::new(HttpConfig {
                proxy_mode: ProxyMode::Http,
                proxy_addr: addr.into(),
                proxy_port: port,
                proxy_user: "alice".into(),
                proxy_pass: "secret".into(),
                ..Default::default()
            });
            assert!(
                pool.client_builder(Duration::from_secs(15))
                    .unwrap()
                    .build()
                    .is_ok(),
                "expected ({addr}, {port}) to build"
            );
        }
    }

    #[test]
    fn none_and_system_proxy_modes_succeed() {
        for mode in [ProxyMode::None, ProxyMode::System] {
            let pool = HttpPool::new(HttpConfig {
                proxy_mode: mode,
                ..Default::default()
            });
            assert!(
                pool.client_builder(Duration::from_secs(15))
                    .unwrap()
                    .build()
                    .is_ok()
            );
        }

        let _http = test_config_guard();
        configure(HttpConfig::from_settings("None", "", 0, "", "", 20));
        assert!(api_client().is_ok());
        assert!(asset_client().is_ok());
        assert!(streaming_client(Duration::from_secs(10)).is_ok());
    }

    #[test]
    fn pool_reuses_client_until_config_changes() -> Result<()> {
        let mut pool = HttpPool::new(HttpConfig::default());
        let _api1 = pool.api_client()?;
        let _api2 = pool.api_client()?;
        assert_eq!(pool.api_builds, 1);

        let _asset1 = pool.asset_client()?;
        let _asset2 = pool.asset_client()?;
        assert_eq!(pool.asset_builds, 1);

        let gen0 = pool.generation;
        pool.configure(HttpConfig::default());
        assert_eq!(pool.generation, gen0);
        let _api3 = pool.api_client()?;
        let _asset3 = pool.asset_client()?;
        assert_eq!(pool.api_builds, 1);
        assert_eq!(pool.asset_builds, 1);

        pool.configure(HttpConfig {
            timeout_secs: 30,
            ..Default::default()
        });
        assert_ne!(pool.generation, gen0);
        let _api4 = pool.api_client()?;
        let _asset4 = pool.asset_client()?;
        assert_eq!(pool.api_builds, 2);
        assert_eq!(pool.asset_builds, 2);
        Ok(())
    }

    #[test]
    fn pool_preserves_clients_on_limit_only_changes_and_invalidates_on_transport_changes()
    -> Result<()> {
        let mut pool = HttpPool::new(HttpConfig::default());
        let _api1 = pool.api_client()?;
        let _asset1 = pool.asset_client()?;
        assert_eq!(pool.api_builds, 1);
        assert_eq!(pool.asset_builds, 1);
        let gen0 = pool.generation;

        // Limit-only update (concurrent_downloads / retry_limit) must update config in place
        // without incrementing generation or clearing cached clients.
        pool.configure(HttpConfig::default().with_transfer_limits(5, 16));
        assert_eq!(pool.generation, gen0);
        assert_eq!(pool.config.retry_limit, 5);
        assert_eq!(pool.config.concurrent_downloads, 16);
        assert!(pool.api.is_some());
        assert!(pool.asset.is_some());
        let _api2 = pool.api_client()?;
        let _asset2 = pool.asset_client()?;
        assert_eq!(pool.api_builds, 1);
        assert_eq!(pool.asset_builds, 1);

        // Changing transport settings (proxy/timeout) must bump generation and clear cached clients.
        assert_eq!(pool.config.proxy_mode, ProxyMode::None);
        pool.configure(
            HttpConfig {
                proxy_mode: ProxyMode::System,
                ..HttpConfig::default()
            }
            .with_transfer_limits(5, 16),
        );
        assert_ne!(pool.generation, gen0);
        assert!(pool.api.is_none());
        assert!(pool.asset.is_none());
        let _api3 = pool.api_client()?;
        let _asset3 = pool.asset_client()?;
        assert_eq!(pool.api_builds, 2);
        assert_eq!(pool.asset_builds, 2);
        Ok(())
    }

    #[test]
    fn changing_the_user_agent_invalidates_pooled_clients() {
        let mut pool = HttpPool::new(HttpConfig::default());
        let original = pool.generation;
        let config = HttpConfig::default().with_user_agent("Fixture/$LAUNCHER_VER");
        assert_eq!(config.user_agent.as_ref().unwrap().to_str().unwrap(),
            format!("Fixture/{}", crate::build_config::APP_VERSION));
        pool.configure(config);
        assert_ne!(pool.generation, original);
        pool.configure(HttpConfig::default().with_user_agent(" "));
        assert!(pool.config.user_agent.is_none());
        assert!(HttpConfig::default().with_user_agent("Invalid\r\nHeader").user_agent.is_none());
    }

    #[test]
    fn from_settings_maps_variants_and_clamps_timeout() {
        let sys = HttpConfig::from_settings("Use system settings", "127.0.0.1", 8080, "", "", 0);
        assert_eq!(sys.proxy_mode, ProxyMode::System);
        assert_eq!(sys.timeout_secs, 1);

        let none = HttpConfig::from_settings("None", "", 0, "", "", 9999);
        assert_eq!(none.proxy_mode, ProxyMode::None);
        assert_eq!(none.timeout_secs, 600);

        let http = HttpConfig::from_settings("HTTP", " 10.0.0.1 ", 3128, "u", "p", 45);
        assert_eq!(http.proxy_mode, ProxyMode::Http);
        assert_eq!(http.proxy_addr, "10.0.0.1");
        assert_eq!(http.timeout_secs, 45);

        let socks = HttpConfig::from_settings("SOCKS5", "127.0.0.1", 1080, "", "", 15);
        assert_eq!(socks.proxy_mode, ProxyMode::Socks5);
    }

    struct MidStreamCancelReader<'a> {
        chunks: [&'a [u8]; 2],
        step: usize,
        cancel: &'a AtomicBool,
    }

    impl Read for MidStreamCancelReader<'_> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if self.step == 0 {
                self.step = 1;
                let data = self.chunks[0];
                let count = data.len().min(buf.len());
                buf[..count].copy_from_slice(&data[..count]);
                self.cancel.store(true, Ordering::Relaxed);
                return Ok(count);
            }
            if self.step == 1 {
                self.step = 2;
                let data = self.chunks[1];
                let count = data.len().min(buf.len());
                buf[..count].copy_from_slice(&data[..count]);
                return Ok(count);
            }
            Ok(0)
        }
    }

    #[test]
    fn read_limited_bytes_enforces_limit_and_cancellation() -> Result<()> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let base = format!("http://{}", listener.local_addr()?);
        let worker = std::thread::spawn(move || {
            let responses = [
                ("Content-Length: 5\r\n", "hello"),
                ("Content-Length: 6\r\n", "hello!"),
                ("", "123456"),
                ("Content-Length: 5\r\n", "hello"),
            ];
            for (extra_hdr, body) in responses {
                let (mut stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(&mut stream);
                let mut line = String::new();
                while reader.read_line(&mut line).unwrap() > 0 {
                    if line == "\r\n" || line == "\n" {
                        break;
                    }
                    line.clear();
                }
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nConnection: close\r\n{extra_hdr}\r\n{body}"
                )
                .unwrap();
            }
        });

        let client = direct_test_client(Duration::from_secs(5));

        let resp = client.get(format!("{base}/ok")).send()?;
        assert_eq!(read_limited_bytes(resp, 5, None)?, b"hello");

        let resp = client.get(format!("{base}/declared-over")).send()?;
        assert!(read_limited_bytes(resp, 5, None).is_err());

        let resp = client.get(format!("{base}/stream-over")).send()?;
        assert!(read_limited_bytes(resp, 5, None).is_err());

        let resp = client.get(format!("{base}/cancelled")).send()?;
        let cancelled = AtomicBool::new(true);
        let err = read_limited_bytes(resp, 1024, Some(&cancelled)).unwrap_err();
        assert!(err.to_string().to_ascii_lowercase().contains("cancel"));

        // Mid-stream cancellation via Read helper
        let mid_cancel = AtomicBool::new(false);
        let reader = MidStreamCancelReader {
            chunks: [b"ab", b"cd"],
            step: 0,
            cancel: &mid_cancel,
        };
        let err = read_limited_reader(reader, None, 1024, Some(&mid_cancel)).unwrap_err();
        assert!(err.to_string().to_ascii_lowercase().contains("cancel"));

        worker.join().unwrap();
        Ok(())
    }

    #[test]
    fn http_proxy_routes_requests_and_attaches_basic_auth() -> Result<()> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let port = listener.local_addr()?.port();
        let worker = std::thread::spawn(move || {
            let mut captured = Vec::new();
            for _ in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(&mut stream);
                let mut headers = Vec::new();
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap() == 0 || line == "\r\n" || line == "\n" {
                        break;
                    }
                    headers.push(line);
                }
                captured.push(headers);
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok"
                )
                .unwrap();
            }
            captured
        });

        let with_auth = HttpPool::new(HttpConfig {
            proxy_mode: ProxyMode::Http,
            proxy_addr: "127.0.0.1".into(),
            proxy_port: port,
            proxy_user: "alice".into(),
            proxy_pass: "secret".into(),
            timeout_secs: 5,
            ..Default::default()
        })
        .client_builder(Duration::from_secs(5))?
        .build()?;
        assert_eq!(
            with_auth
                .get("http://example.invalid/auth")
                .send()?
                .text()?,
            "ok"
        );

        let without_auth = HttpPool::new(HttpConfig {
            proxy_mode: ProxyMode::Http,
            proxy_addr: "127.0.0.1".into(),
            proxy_port: port,
            proxy_user: "   ".into(),
            proxy_pass: "ignored".into(),
            timeout_secs: 5,
            ..Default::default()
        })
        .client_builder(Duration::from_secs(5))?
        .build()?;
        assert_eq!(
            without_auth
                .get("http://example.invalid/noauth")
                .send()?
                .text()?,
            "ok"
        );

        let requests = worker.join().unwrap();
        assert!(
            requests[0]
                .iter()
                .any(|h| h.eq_ignore_ascii_case("proxy-authorization: Basic YWxpY2U6c2VjcmV0\r\n"))
        );
        assert!(
            !requests[1]
                .iter()
                .any(|h| h.to_ascii_lowercase().starts_with("proxy-authorization:"))
        );
        Ok(())
    }

    #[test]
    fn dynamic_client_cache_reuses_until_generation_changes() -> Result<()> {
        let generation = std::sync::atomic::AtomicU64::new(0);
        let cache = DynamicClientCache::new();
        let build = || Ok(direct_test_client(Duration::from_secs(10)));

        let c1 = cache.get_or_init_with_generation(|| generation.load(Ordering::Relaxed), build)?;
        let c2 = cache.get_or_init_with_generation(|| generation.load(Ordering::Relaxed), build)?;
        assert!(Arc::ptr_eq(&c1, &c2));

        generation.store(1, Ordering::Relaxed);
        let c3 = cache.get_or_init_with_generation(|| generation.load(Ordering::Relaxed), build)?;
        assert!(!Arc::ptr_eq(&c1, &c3));
        Ok(())
    }

    #[test]
    fn http_config_transfer_limits_default_and_clamp() {
        let defaults = HttpConfig::default();
        assert_eq!(defaults.retry_limit, 2);
        assert_eq!(defaults.concurrent_downloads, 6);

        let low = HttpConfig::from_settings("None", "", 0, "", "", 15).with_transfer_limits(0, 0);
        assert_eq!(low.retry_limit, 0);
        assert_eq!(low.concurrent_downloads, 1);

        let high = HttpConfig::from_settings("None", "", 0, "", "", 15).with_transfer_limits(4, 99);
        assert_eq!(high.retry_limit, 4);
        assert_eq!(high.concurrent_downloads, 50);

        let _http = test_config_guard();
        configure(high);
        assert_eq!(configured_retry_limit(), 4);
        assert_eq!(configured_concurrent_downloads(), 50);
        let opts = DownloadJobOptions::new("Sync", true);
        assert_eq!(opts.workers, 50);
        assert_eq!(opts.max_tries, 4);
        assert!(opts.ask_retry);
    }

    #[test]
    fn parse_retry_after_at_handles_seconds_http_dates_and_past_clamping() {
        let now = chrono::DateTime::parse_from_rfc3339("2015-10-21T07:28:00Z").unwrap();

        assert_eq!(parse_retry_after_at("0", now), Some(0));
        assert_eq!(parse_retry_after_at(" 42 ", now), Some(42));
        assert_eq!(parse_retry_after_at("-5", now), None);
        assert_eq!(parse_retry_after_at("", now), None);
        assert_eq!(parse_retry_after_at("invalid", now), None);

        assert_eq!(
            parse_retry_after_at("Wed, 21 Oct 2015 07:28:10 +0000", now),
            Some(10)
        );
        assert_eq!(
            parse_retry_after_at("Wed, 21 Oct 2015 07:28:15 GMT", now),
            Some(15)
        );
        assert_eq!(
            parse_retry_after_at("Wed, 21 Oct 2015 07:27:50 GMT", now),
            Some(0)
        );
        assert_eq!(
            parse_retry_after_at("Wednesday, 21-Oct-15 07:28:12 GMT", now),
            Some(12)
        );
        assert_eq!(
            parse_retry_after_at("Wed Oct 21 07:28:09 2015", now),
            Some(9)
        );
        let now_single_digit =
            chrono::DateTime::parse_from_rfc3339("2015-10-06T07:28:00Z").unwrap();
        assert_eq!(
            parse_retry_after_at("Tue Oct  6 07:28:07 2015", now_single_digit),
            Some(7)
        );
    }

    struct CancelAfterFirstWrite<'a> {
        inner: Vec<u8>,
        cancel: &'a AtomicBool,
    }

    impl Write for CancelAfterFirstWrite<'_> {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.inner.extend_from_slice(buf);
            if !buf.is_empty() {
                self.cancel.store(true, Ordering::Relaxed);
            }
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn buffered_download_completes_while_data_keeps_arriving() -> Result<()> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let url = format!("http://{}", listener.local_addr()?);
        let payload = [b'a'; 16 * 1024];
        let worker = thread::spawn(move || -> io::Result<()> {
            let (mut stream, _) = listener.accept()?;
            let mut reader = BufReader::new(&mut stream);
            let mut line = String::new();
            while reader.read_line(&mut line)? > 0 && line != "\r\n" {
                line.clear();
            }
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                payload.len()
            )?;
            for (index, chunk) in payload.chunks(4 * 1024).enumerate() {
                if index != 0 {
                    thread::sleep(Duration::from_millis(375));
                }
                stream.write_all(chunk)?;
            }
            Ok(())
        });
        let timeout = Duration::from_secs(1);
        let client = HttpPool::new(HttpConfig {
            timeout_secs: timeout.as_secs(),
            proxy_mode: ProxyMode::None,
            ..HttpConfig::default()
        })
        .asset_client()?;
        let started = Instant::now();
        let response = client.get(url).send()?;
        let mut output = tempfile::NamedTempFile::new()?;
        let size = payload.len() as u64;
        assert_eq!(
            stream_to_file(response, &mut output, size, Some(size), None, None, None)?,
            size,
        );
        worker.join().unwrap()?;
        assert!(started.elapsed() > timeout);
        assert_eq!(std::fs::read(output.path())?, payload);
        Ok(())
    }

    #[test]
    fn pooled_asset_timeout_applies_when_response_data_stops_arriving() -> Result<()> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let url = format!("http://{}", listener.local_addr()?);
        let (release, wait) = mpsc::channel();
        let (received, wait_for_first_byte) = mpsc::channel();
        let worker = thread::spawn(move || -> io::Result<()> {
            let (mut stream, _) = listener.accept()?;
            stream.set_read_timeout(Some(Duration::from_secs(2)))?;
            let mut reader = BufReader::new(&mut stream);
            let mut line = String::new();
            while reader.read_line(&mut line)? > 0 && line != "\r\n" {
                line.clear();
            }
            stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\na")?;
            wait_for_first_byte.recv_timeout(Duration::from_secs(3)).unwrap();
            if wait.recv_timeout(Duration::from_millis(1800)).is_err() {
                stream.write_all(b"b")?;
            }
            Ok(())
        });
        let client = HttpPool::new(HttpConfig {
            timeout_secs: 1,
            proxy_mode: ProxyMode::None,
            ..HttpConfig::default()
        })
        .asset_client()?;
        let mut response = client.get(url).send()?;
        let mut byte = [0];
        response.read_exact(&mut byte)?;
        assert_eq!(&byte, b"a");
        received.send(())?;
        let result = response.read_exact(&mut byte);
        let _ = release.send(());
        worker.join().unwrap()?;
        assert!(result.is_err(), "An idle transfer should time out");
        Ok(())
    }

    #[test]
    fn missing_retry_after_uses_a_cancellable_fallback_wait() -> Result<()> {
        let url = Url::parse("https://example.invalid/limited")?;
        let progress = TaskProgress::noop();
        let worker_progress = Arc::clone(&progress);
        let watcher = thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(2);
            while Instant::now() < deadline {
                let snapshot = worker_progress.snapshot();
                let waiting = "Rate Limited: Waiting 10 seconds";
                if snapshot.status == waiting || snapshot.steps.iter().any(|step| step.status == waiting) {
                    worker_progress.abort();
                    return true;
                }
                thread::sleep(Duration::from_millis(5));
            }
            worker_progress.abort();
            false
        });
        let result = run_download_job(
            &[url],
            DownloadJobOptions { job_name: "Fallback", workers: 1, max_tries: 0, ask_retry: false },
            Some(&progress),
            progress.cancelled_flag(),
            |url| Some(url.clone()),
            |url, _, _| Err(TransferError::from_http_status(
                Some(url), reqwest::StatusCode::TOO_MANY_REQUESTS, None,
            )),
        );
        assert!(result.is_err());
        assert!(watcher.join().unwrap(), "The request should wait before retrying without Retry-After");
        Ok(())
    }

    #[test]
    fn stream_to_writer_streams_chunks_reports_progress_and_validates_digests() -> Result<()> {
        use md5::{Digest as _, Md5};
        use sha1::Sha1;
        use sha2::Sha512;

        let payload: Vec<u8> = (0..(72 * 1024)).map(|i| (i % 251) as u8).collect();
        let sha1_upper = format!("{:X}", Sha1::digest(&payload));
        let sha512_lower = format!("{:x}", Sha512::digest(&payload));
        let md5_lower = format!("{:x}", Md5::digest(&payload));

        let listener = TcpListener::bind("127.0.0.1:0")?;
        let base = format!("http://{}", listener.local_addr()?);
        let payload_srv = payload.clone();
        let worker = thread::spawn(move || {
            for mode in [
                "paced",
                "sha512",
                "md5",
                "bad-hash",
                "bad-size",
                "over-declared",
                "over-stream",
                "cancel-mid",
            ] {
                let (mut stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(&mut stream);
                let mut line = String::new();
                while reader.read_line(&mut line).unwrap() > 0 {
                    if line == "\r\n" || line == "\n" {
                        break;
                    }
                    line.clear();
                }
                match mode {
                    "paced" => {
                        let header = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            payload_srv.len()
                        );
                        stream.write_all(header.as_bytes()).unwrap();
                        stream.write_all(&payload_srv[..32 * 1024]).unwrap();
                        stream.flush().unwrap();
                        thread::sleep(Duration::from_millis(65));
                        stream.write_all(&payload_srv[32 * 1024..]).unwrap();
                    }
                    "sha512" | "md5" | "bad-hash" | "bad-size" => {
                        let header = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            payload_srv.len()
                        );
                        stream.write_all(header.as_bytes()).unwrap();
                        stream.write_all(&payload_srv).unwrap();
                    }
                    "over-declared" => {
                        let body = b"123456";
                        let header = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len()
                        );
                        stream.write_all(header.as_bytes()).unwrap();
                        stream.write_all(body).unwrap();
                    }
                    "over-stream" => {
                        stream
                            .write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n123456")
                            .unwrap();
                    }
                    "cancel-mid" => {
                        let half = vec![b'a'; 20 * 1024];
                        let header = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            half.len() * 2
                        );
                        let _ = stream.write_all(header.as_bytes());
                        let _ = stream.write_all(&half);
                        let _ = stream.flush();
                        thread::sleep(Duration::from_millis(25));
                        let _ = stream.write_all(&half);
                    }
                    _ => unreachable!(),
                }
            }
        });

        let client = direct_test_client(Duration::from_secs(5));
        let progress = crate::system::progress::TaskProgress::noop();
        let step = progress.begin_step("Requesting payload");

        let resp = client.get(format!("{base}/paced")).send()?;
        let mut out = Vec::new();
        let written = stream_to_writer(
            resp,
            &mut out,
            1024 * 1024,
            Some(payload.len() as u64),
            Some(ExpectedHash {
                kind: DigestKind::Sha1,
                hex: &sha1_upper,
            }),
            None,
            Some(&step),
        )?;
        assert_eq!(written, payload.len() as u64);
        assert_eq!(out, payload);
        let snap = progress.snapshot();
        assert_eq!(snap.current, payload.len() as u64);
        assert_eq!(snap.total, Some(payload.len() as u64));
        assert!(
            snap.details.contains(" /s ("),
            "expected speed/ETA details, got {:?}",
            snap.details
        );
        step.finish_ok();

        let mut out2 = Vec::new();
        stream_to_writer(
            client.get(format!("{base}/sha512")).send()?,
            &mut out2,
            1024 * 1024,
            None,
            Some(ExpectedHash {
                kind: DigestKind::Sha512,
                hex: &sha512_lower,
            }),
            None,
            None,
        )?;
        assert_eq!(out2, payload);

        let mut out3 = Vec::new();
        stream_to_writer(
            client.get(format!("{base}/md5")).send()?,
            &mut out3,
            1024 * 1024,
            None,
            Some(ExpectedHash {
                kind: DigestKind::Md5,
                hex: &md5_lower,
            }),
            None,
            None,
        )?;

        let err_hash = stream_to_writer(
            client.get(format!("{base}/bad-hash")).send()?,
            &mut Vec::new(),
            1024 * 1024,
            None,
            Some(ExpectedHash {
                kind: DigestKind::Sha1,
                hex: &"0".repeat(40),
            }),
            None,
            None,
        )
        .unwrap_err();
        assert!(err_hash.to_string().to_ascii_lowercase().contains("checksum"));

        let err_size = stream_to_writer(
            client.get(format!("{base}/bad-size")).send()?,
            &mut Vec::new(),
            1024 * 1024,
            Some(123),
            None,
            None,
            None,
        )
        .unwrap_err();
        assert!(err_size.to_string().to_ascii_lowercase().contains("size"));

        assert!(
            stream_to_writer(
                client.get(format!("{base}/over-declared")).send()?,
                &mut Vec::new(),
                5,
                None,
                None,
                None,
                None,
            )
            .is_err()
        );
        assert!(
            stream_to_writer(
                client.get(format!("{base}/over-stream")).send()?,
                &mut Vec::new(),
                5,
                None,
                None,
                None,
                None,
            )
            .is_err()
        );

        let cancel_flag = AtomicBool::new(false);
        let mut cancel_sink = CancelAfterFirstWrite {
            inner: Vec::new(),
            cancel: &cancel_flag,
        };
        let err_cancel = stream_to_writer(
            client.get(format!("{base}/cancel-mid")).send()?,
            &mut cancel_sink,
            1024 * 1024,
            None,
            None,
            Some(&cancel_flag),
            None,
        )
        .unwrap_err();
        assert!(err_cancel.to_string().to_ascii_lowercase().contains("cancel"));

        worker.join().unwrap();
        Ok(())
    }

    #[test]
    fn run_download_job_runs_concurrently_and_handles_empty_single_and_multi_step() -> Result<()> {
        let empty_progress = crate::system::progress::TaskProgress::noop();
        let empty: [&str; 0] = [];
        run_download_job(
            &empty,
            DownloadJobOptions {
                job_name: "Empty",
                workers: 4,
                max_tries: 2,
                ask_retry: false,
            },
            Some(&empty_progress),
            empty_progress.cancelled_flag(),
            |_| None,
            |_, _, _| Ok(()),
        )?;
        let empty_snap = empty_progress.snapshot();
        assert_eq!(empty_snap.current, 0);
        assert_eq!(empty_snap.total, Some(0));

        let listener = TcpListener::bind("127.0.0.1:0")?;
        let addr = listener.local_addr()?;
        let server = thread::spawn(move || {
            let mut handles = Vec::new();
            for _ in 0..4 {
                let (mut stream, _) = listener.accept().unwrap();
                handles.push(thread::spawn(move || {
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
                    let body = if req_line.contains("/single") {
                        b"single-payload".as_slice()
                    } else {
                        b"ok".as_slice()
                    };
                    let header = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    stream.write_all(header.as_bytes()).unwrap();
                    stream.write_all(body).unwrap();
                }));
            }
            for h in handles {
                h.join().unwrap();
            }
        });

        let client = direct_test_client(Duration::from_secs(5));

        let single_progress = crate::system::progress::TaskProgress::noop();
        let single_items = [reqwest::Url::parse(&format!(
            "http://user:pass@{addr}/single#secret"
        ))?];
        run_download_job(
            &single_items,
            DownloadJobOptions {
                job_name: "Single",
                workers: 4,
                max_tries: 2,
                ask_retry: false,
            },
            Some(&single_progress),
            single_progress.cancelled_flag(),
            |u| Some(u.clone()),
            |url, step, cancelled| {
                let resp = client
                    .get(url.as_str())
                    .send()
                    .map_err(|e| TransferError::from_reqwest(Some(url), e))?;
                let mut buf = Vec::new();
                stream_to_writer(
                    resp,
                    &mut buf,
                    1024,
                    None,
                    None,
                    Some(cancelled),
                    Some(step),
                )
                .map_err(|e| TransferError::from_anyhow(Some(url), e))?;
                Ok(())
            },
        )?;
        let s_snap = single_progress.snapshot();
        assert!(!s_snap.is_multi_step);
        assert_eq!(s_snap.current, 14);
        assert_eq!(s_snap.total, Some(14));
        assert!(s_snap.status.starts_with("Requesting http://"));
        assert!(!s_snap.status.contains("pass"));
        assert!(!s_snap.status.contains("secret"));

        let multi_progress = crate::system::progress::TaskProgress::noop();
        let multi_items = [
            reqwest::Url::parse(&format!("http://{addr}/m0"))?,
            reqwest::Url::parse(&format!("http://{addr}/m1"))?,
            reqwest::Url::parse(&format!("http://{addr}/m2"))?,
        ];
        let active = AtomicUsize::new(0);
        let peak = AtomicUsize::new(0);
        let pair = (Mutex::new(0usize), std::sync::Condvar::new());
        run_download_job(
            &multi_items,
            DownloadJobOptions {
                job_name: "Multi",
                workers: 2,
                max_tries: 2,
                ask_retry: false,
            },
            Some(&multi_progress),
            multi_progress.cancelled_flag(),
            |u| Some(u.clone()),
            |url, step, cancelled| {
                let running = active.fetch_add(1, Ordering::Relaxed) + 1;
                peak.fetch_max(running, Ordering::Relaxed);
                let (lock, cv) = &pair;
                let mut seen = lock.lock().unwrap();
                *seen += 1;
                let idx = *seen;
                cv.notify_all();
                if idx <= 2 {
                    let (g, _) = cv
                        .wait_timeout_while(seen, Duration::from_secs(3), |c| *c < 2)
                        .unwrap();
                    assert!(*g >= 2, "two workers must execute concurrently");
                } else {
                    drop(seen);
                }
                let resp = client
                    .get(url.as_str())
                    .send()
                    .map_err(|e| TransferError::from_reqwest(Some(url), e))?;
                stream_to_writer(
                    resp,
                    &mut Vec::new(),
                    1024,
                    None,
                    None,
                    Some(cancelled),
                    Some(step),
                )
                .map_err(|e| TransferError::from_anyhow(Some(url), e))?;
                active.fetch_sub(1, Ordering::Relaxed);
                Ok(())
            },
        )?;
        server.join().unwrap();
        assert_eq!(peak.load(Ordering::Relaxed), 2);
        let m_snap = multi_progress.snapshot();
        assert!(m_snap.is_multi_step);
        assert_eq!(m_snap.current, 3);
        assert_eq!(m_snap.total, Some(3));
        assert_eq!(m_snap.details, "3 out of 3 complete");
        Ok(())
    }

    #[test]
    fn download_abort_skips_unstarted_children() {
        let progress = TaskProgress::noop();
        let invoked = AtomicUsize::new(0);
        let result = run_download_job(
            &[1, 2, 3],
            DownloadJobOptions {
                job_name: "Queued transfers",
                workers: 1,
                max_tries: 1,
                ask_retry: true,
            },
            Some(&progress),
            progress.cancelled_flag(),
            |_| None,
            |_, _, _| {
                invoked.fetch_add(1, Ordering::Relaxed);
                progress.abort();
                Err(TransferError::cancelled(None))
            },
        );
        assert!(result.unwrap_err().to_string().contains("cancelled"));
        assert_eq!(invoked.load(Ordering::Relaxed), 1);
        let snap = progress.snapshot();
        assert_eq!(snap.steps.len(), 2);
        assert_eq!(snap.steps[1].parent_uid, Some(snap.steps[0].uid));
        assert!(snap.retry_prompt.is_none());
    }

    #[test]
    fn download_retries_only_recoverable_children() {
        let progress = TaskProgress::noop();
        let local = AtomicUsize::new(0);
        let network = AtomicUsize::new(0);
        let result = run_download_job(
            &[true, false],
            DownloadJobOptions {
                job_name: "Mixed failures",
                workers: 2,
                max_tries: 1,
                ask_retry: true,
            },
            Some(&progress),
            progress.cancelled_flag(),
            |_| None,
            |permanent, _, _| {
                if *permanent {
                    local.fetch_add(1, Ordering::Relaxed);
                    let error = io::Error::from(io::ErrorKind::PermissionDenied);
                    return Err(TransferError::from_anyhow(None, error.into()));
                }
                if network.fetch_add(1, Ordering::Relaxed) == 0 {
                    return Err(TransferError::from_http_status(
                        None,
                        reqwest::StatusCode::INTERNAL_SERVER_ERROR,
                        None,
                    ));
                }
                Ok(())
            },
        );
        assert!(result.unwrap_err().to_string().contains("Mixed failures"));
        assert_eq!(local.load(Ordering::Relaxed), 1);
        assert_eq!(network.load(Ordering::Relaxed), 2);
        assert!(progress.snapshot().retry_prompt.is_none());
    }

    #[test]
    fn run_download_job_skips_auto_retry_on_404_and_runs_siblings() -> Result<()> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let addr = listener.local_addr()?;
        let hits_404 = Arc::new(AtomicUsize::new(0));
        let hits_200 = Arc::new(AtomicUsize::new(0));
        let h404 = Arc::clone(&hits_404);
        let h200 = Arc::clone(&hits_200);

        let server = thread::spawn(move || {
            for _ in 0..2 {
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
                if req_line.contains("/missing") {
                    h404.fetch_add(1, Ordering::Relaxed);
                    stream
                        .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                        .unwrap();
                } else {
                    h200.fetch_add(1, Ordering::Relaxed);
                    stream
                        .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
                        .unwrap();
                }
            }
        });

        let client = direct_test_client(Duration::from_secs(5));
        let progress = crate::system::progress::TaskProgress::noop();
        let items = [
            reqwest::Url::parse(&format!("http://{addr}/missing"))?,
            reqwest::Url::parse(&format!("http://{addr}/ok"))?,
        ];
        let err = run_download_job(
            &items,
            DownloadJobOptions {
                job_name: "404 Test",
                workers: 1,
                max_tries: 2,
                ask_retry: false,
            },
            Some(&progress),
            progress.cancelled_flag(),
            |u| Some(u.clone()),
            |url, step, cancelled| {
                let resp = client
                    .get(url.as_str())
                    .send()
                    .map_err(|e| TransferError::from_reqwest(Some(url), e))?;
                if !resp.status().is_success() {
                    return Err(TransferError::from_http_status(
                        Some(url),
                        resp.status(),
                        None,
                    ));
                }
                stream_to_writer(
                    resp,
                    &mut Vec::new(),
                    1024,
                    None,
                    None,
                    Some(cancelled),
                    Some(step),
                )
                .map_err(|e| TransferError::from_anyhow(Some(url), e))?;
                Ok(())
            },
        )
        .unwrap_err();
        server.join().unwrap();
        assert_eq!(hits_404.load(Ordering::Relaxed), 1);
        assert_eq!(hits_200.load(Ordering::Relaxed), 1);
        assert!(err.to_string().contains("404"));
        Ok(())
    }

    #[test]
    fn run_download_job_performs_1_plus_max_tries_and_retries_only_failed_items() -> Result<()> {
        // Part A: transient 500 x2 then 200 succeeds on attempt 3 without prompt_retry
        let listener_a = TcpListener::bind("127.0.0.1:0")?;
        let addr_a = listener_a.local_addr()?;
        let hits_a = Arc::new(AtomicUsize::new(0));
        let hits_a_srv = Arc::clone(&hits_a);
        let srv_a = thread::spawn(move || {
            for attempt in 0..3 {
                let (mut stream, _) = listener_a.accept().unwrap();
                let mut reader = BufReader::new(&mut stream);
                let mut line = String::new();
                while reader.read_line(&mut line).unwrap() > 0 {
                    if line == "\r\n" || line == "\n" {
                        break;
                    }
                    line.clear();
                }
                hits_a_srv.fetch_add(1, Ordering::Relaxed);
                if attempt < 2 {
                    stream
                        .write_all(b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                        .unwrap();
                } else {
                    stream
                        .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
                        .unwrap();
                }
            }
        });

        let client = direct_test_client(Duration::from_secs(5));
        let prog_a = crate::system::progress::TaskProgress::noop();
        let items_a = [reqwest::Url::parse(&format!("http://{addr_a}/transient"))?];
        run_download_job(
            &items_a,
            DownloadJobOptions {
                job_name: "Transient",
                workers: 1,
                max_tries: 2,
                ask_retry: true,
            },
            Some(&prog_a),
            prog_a.cancelled_flag(),
            |u| Some(u.clone()),
            |url, step, cancelled| {
                let resp = client
                    .get(url.as_str())
                    .send()
                    .map_err(|e| TransferError::from_reqwest(Some(url), e))?;
                if !resp.status().is_success() {
                    return Err(TransferError::from_http_status(Some(url), resp.status(), None));
                }
                stream_to_writer(
                    resp,
                    &mut Vec::new(),
                    1024,
                    None,
                    None,
                    Some(cancelled),
                    Some(step),
                )
                .map_err(|e| TransferError::from_anyhow(Some(url), e))?;
                Ok(())
            },
        )?;
        srv_a.join().unwrap();
        assert_eq!(hits_a.load(Ordering::Relaxed), 3);

        // Part B: 2 items [ok, fail x3 then ok] -> prompt_retry fires at attempt 3, Retry runs ONLY failed item
        let listener_b = TcpListener::bind("127.0.0.1:0")?;
        let addr_b = listener_b.local_addr()?;
        let ok_hits = Arc::new(AtomicUsize::new(0));
        let fail_hits = Arc::new(AtomicUsize::new(0));
        let ok_hits_srv = Arc::clone(&ok_hits);
        let fail_hits_srv = Arc::clone(&fail_hits);
        let srv_b = thread::spawn(move || {
            for _ in 0..5 {
                let (mut stream, _) = listener_b.accept().unwrap();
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
                if req_line.contains("/good") {
                    ok_hits_srv.fetch_add(1, Ordering::Relaxed);
                    stream
                        .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
                        .unwrap();
                } else {
                    let count = fail_hits_srv.fetch_add(1, Ordering::Relaxed) + 1;
                    if count <= 3 {
                        stream
                            .write_all(b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                            .unwrap();
                    } else {
                        stream
                            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
                            .unwrap();
                    }
                }
            }
        });

        let prog_b = crate::system::progress::TaskProgress::noop();
        let p_ui = Arc::clone(&prog_b);
        let ui_thread = thread::spawn(move || {
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            loop {
                if let Some(prompt) = p_ui.snapshot().retry_prompt {
                    assert_eq!(prompt.attempt, 3);
                    assert_eq!(prompt.total_requests, 2);
                    assert_eq!(prompt.failed_requests.len(), 1);
                    let failed_url = &prompt.failed_requests[0].url;
                    assert!(!failed_url.contains("alice"));
                    assert!(!failed_url.contains("s3cr3t"));
                    assert!(!failed_url.contains("oauth_token"));
                    p_ui.resolve_retry(crate::system::progress::RetryDecision::Retry);
                    break;
                }
                assert!(std::time::Instant::now() < deadline, "timed out waiting for retry_prompt");
                thread::sleep(Duration::from_millis(5));
            }
        });

        let client_b = direct_test_client(Duration::from_secs(5));
        let items_b = [
            reqwest::Url::parse(&format!("http://{addr_b}/good"))?,
            reqwest::Url::parse(&format!("http://alice:s3cr3t@{addr_b}/flaky#oauth_token=abc"))?,
        ];
        run_download_job(
            &items_b,
            DownloadJobOptions {
                job_name: "Retry Only Failed",
                workers: 1,
                max_tries: 2,
                ask_retry: true,
            },
            Some(&prog_b),
            prog_b.cancelled_flag(),
            |u| Some(u.clone()),
            |url, step, cancelled| {
                let resp = client_b
                    .get(url.as_str())
                    .send()
                    .map_err(|e| TransferError::from_reqwest(Some(url), e))?;
                if !resp.status().is_success() {
                    return Err(TransferError::from_http_status(Some(url), resp.status(), None));
                }
                stream_to_writer(
                    resp,
                    &mut Vec::new(),
                    1024,
                    None,
                    None,
                    Some(cancelled),
                    Some(step),
                )
                .map_err(|e| TransferError::from_anyhow(Some(url), e))?;
                Ok(())
            },
        )?;
        ui_thread.join().unwrap();
        srv_b.join().unwrap();
        assert_eq!(ok_hits.load(Ordering::Relaxed), 1);
        assert_eq!(fail_hits.load(Ordering::Relaxed), 4);

        // Part C: RetryDecision::Abort stops cleanly without marking cancelled
        let prog_c = crate::system::progress::TaskProgress::noop();
        let p_ui_c = Arc::clone(&prog_c);
        let ui_c = thread::spawn(move || {
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            while p_ui_c.snapshot().retry_prompt.is_none() {
                assert!(std::time::Instant::now() < deadline);
                thread::sleep(Duration::from_millis(5));
            }
            p_ui_c.resolve_retry(crate::system::progress::RetryDecision::Abort);
        });
        let items_c = [reqwest::Url::parse("https://example.invalid/always-fail")?];
        let abort_err = run_download_job(
            &items_c,
            DownloadJobOptions {
                job_name: "Abort Retry",
                workers: 1,
                max_tries: 1,
                ask_retry: true,
            },
            Some(&prog_c),
            prog_c.cancelled_flag(),
            |u| Some(u.clone()),
            |url, _, _| {
                Err(TransferError {
                    url_for_display: crate::system::progress::truncate_url_human_friendly(
                        url,
                        usize::MAX,
                        false,
                    ),
                    message: "HTTP 500".to_owned(),
                    http_status: Some(500),
                    retry_after_secs: None,
                    is_network_offline: false,
                    is_cancelled: false,
                    permanent_local_failure: false,
                })
            },
        )
        .unwrap_err();
        ui_c.join().unwrap();
        assert!(!prog_c.is_cancelled());
        assert!(abort_err.to_string().contains("Abort Retry"));
        Ok(())
    }

    #[test]
    fn run_download_job_respects_429_retry_after_and_aborts_mid_wait() -> Result<()> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let addr = listener.local_addr()?;
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_srv = Arc::clone(&hits);
        let server = thread::spawn(move || {
            for idx in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(&mut stream);
                let mut line = String::new();
                while reader.read_line(&mut line).unwrap() > 0 {
                    if line == "\r\n" || line == "\n" {
                        break;
                    }
                    line.clear();
                }
                hits_srv.fetch_add(1, Ordering::Relaxed);
                if idx == 0 {
                    stream
                        .write_all(b"HTTP/1.1 429 Too Many Requests\r\nRetry-After: 1\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                        .unwrap();
                } else {
                    stream
                        .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
                        .unwrap();
                }
            }
        });

        let client = direct_test_client(Duration::from_secs(5));
        let progress = crate::system::progress::TaskProgress::noop();
        let saw_wait_status = Arc::new(AtomicBool::new(false));
        let saw_wait_cb = Arc::clone(&saw_wait_status);
        let p_poll = Arc::clone(&progress);
        let watcher = thread::spawn(move || {
            let deadline = std::time::Instant::now() + Duration::from_secs(3);
            while std::time::Instant::now() < deadline {
                if p_poll
                    .snapshot()
                    .steps
                    .iter()
                    .any(|s| s.status.contains("Rate Limited: Waiting 1 second"))
                {
                    saw_wait_cb.store(true, Ordering::Relaxed);
                    break;
                }
                thread::sleep(Duration::from_millis(10));
            }
        });

        let items = [reqwest::Url::parse(&format!("http://{addr}/limited"))?];
        run_download_job(
            &items,
            DownloadJobOptions {
                job_name: "Rate Limit",
                workers: 1,
                max_tries: 0,
                ask_retry: false,
            },
            Some(&progress),
            progress.cancelled_flag(),
            |u| Some(u.clone()),
            |url, step, cancelled| {
                let resp = client
                    .get(url.as_str())
                    .send()
                    .map_err(|e| TransferError::from_reqwest(Some(url), e))?;
                if resp.status().as_u16() == 429 {
                    let retry_after = resp
                        .headers()
                        .get(reqwest::header::RETRY_AFTER)
                        .and_then(|v| v.to_str().ok())
                        .and_then(parse_retry_after);
                    return Err(TransferError::from_http_status(
                        Some(url),
                        resp.status(),
                        retry_after,
                    ));
                }
                stream_to_writer(
                    resp,
                    &mut Vec::new(),
                    1024,
                    None,
                    None,
                    Some(cancelled),
                    Some(step),
                )
                .map_err(|e| TransferError::from_anyhow(Some(url), e))?;
                Ok(())
            },
        )?;
        server.join().unwrap();
        watcher.join().unwrap();
        assert_eq!(hits.load(Ordering::Relaxed), 2);
        assert!(saw_wait_status.load(Ordering::Relaxed));

        // An explicit Retry-After above the wait cap is handed back to the job.
        {
            let retry_after = Some(61);
            let started = std::time::Instant::now();
            let over_items = [reqwest::Url::parse("https://example.invalid/over60")?];
            let over_prog = crate::system::progress::TaskProgress::noop();
            assert!(
                run_download_job(
                    &over_items,
                    DownloadJobOptions {
                        job_name: "Over 60",
                        workers: 1,
                        max_tries: 0,
                        ask_retry: false,
                    },
                    Some(&over_prog),
                    over_prog.cancelled_flag(),
                    |u| Some(u.clone()),
                    |url, _, _| Err(TransferError::from_http_status(
                        Some(url),
                        reqwest::StatusCode::TOO_MANY_REQUESTS,
                        retry_after,
                    )),
                )
                .is_err()
            );
            assert!(started.elapsed() < Duration::from_secs(1));
        }

        let over_items = [reqwest::Url::parse("https://example.invalid/over60")?];

        // 429 capped at 4 retries (5 calls total) with Retry-After: 0
        let zero_attempts = AtomicUsize::new(0);
        let zero_prog = crate::system::progress::TaskProgress::noop();
        assert!(
            run_download_job(
                &over_items,
                DownloadJobOptions {
                    job_name: "Cap 4",
                    workers: 1,
                    max_tries: 0,
                    ask_retry: false,
                },
                Some(&zero_prog),
                zero_prog.cancelled_flag(),
                |u| Some(u.clone()),
                |url, _, _| {
                    zero_attempts.fetch_add(1, Ordering::Relaxed);
                    Err(TransferError::from_http_status(
                        Some(url),
                        reqwest::StatusCode::TOO_MANY_REQUESTS,
                        Some(0),
                    ))
                },
            )
            .is_err()
        );
        assert_eq!(zero_attempts.load(Ordering::Relaxed), 5);

        // Mid-wait abort during Retry-After: 10 cancels promptly
        let abort_prog = crate::system::progress::TaskProgress::noop();
        let p_abort = Arc::clone(&abort_prog);
        let aborter = thread::spawn(move || {
            let deadline = std::time::Instant::now() + Duration::from_secs(2);
            while std::time::Instant::now() < deadline {
                if p_abort
                    .snapshot()
                    .steps
                    .iter()
                    .any(|s| s.status.contains("Rate Limited: Waiting"))
                {
                    p_abort.abort();
                    break;
                }
                thread::sleep(Duration::from_millis(10));
            }
        });
        let abort_start = std::time::Instant::now();
        let abort_res = run_download_job(
            &over_items,
            DownloadJobOptions {
                job_name: "Abort 429",
                workers: 1,
                max_tries: 2,
                ask_retry: true,
            },
            Some(&abort_prog),
            abort_prog.cancelled_flag(),
            |u| Some(u.clone()),
            |url, _, _| {
                Err(TransferError::from_http_status(
                    Some(url),
                    reqwest::StatusCode::TOO_MANY_REQUESTS,
                    Some(10),
                ))
            },
        );
        aborter.join().unwrap();
        assert!(abort_res.is_err());
        assert!(abort_start.elapsed() < Duration::from_secs(2));
        assert!(abort_prog.is_cancelled());
        Ok(())
    }

    #[derive(Debug)]
    struct NestedTestError {
        msg: String,
        source: Option<Box<dyn StdError + Send + Sync>>,
    }

    impl fmt::Display for NestedTestError {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str(&self.msg)
        }
    }

    impl StdError for NestedTestError {
        fn source(&self) -> Option<&(dyn StdError + 'static)> {
            self.source.as_ref().map(|e| &**e as _)
        }
    }

    struct FailingDnsResolver {
        message: &'static str,
    }

    impl reqwest::dns::Resolve for FailingDnsResolver {
        fn resolve(&self, _name: reqwest::dns::Name) -> reqwest::dns::Resolving {
            let msg = self.message;
            Box::pin(async move {
                Err(Box::new(io::Error::other(msg)) as Box<dyn StdError + Send + Sync>)
            })
        }
    }

    #[test]
    fn is_error_chain_offline_inspects_nested_sources_and_rejects_transient_io_kinds() {
        let wrap = |inner: Box<dyn StdError + Send + Sync>| NestedTestError {
            msg: "error sending request".to_owned(),
            source: Some(inner),
        };

        for offline_msg in [
            "dns error",
            "failed to lookup address information: Temporary failure in name resolution",
            "failed to lookup address information: Name or service not known",
            "failed to lookup address information: nodename nor servname provided, or not known",
            "No such host is known. (os error 11001)",
            "This is usually a temporary error during hostname resolution (os error 11002)",
            "Network is unreachable",
            "A socket operation was attempted to an unreachable network. (os error 10051)",
            "No route to host",
            "A socket operation was attempted to an unreachable host. (os error 10065)",
            "failed to resolve host",
        ] {
            let err = wrap(Box::new(NestedTestError {
                msg: offline_msg.to_owned(),
                source: None,
            }));
            assert!(
                is_error_chain_offline(&err),
                "expected offline=true for inner error '{offline_msg}'"
            );
        }

        for kind in [
            io::ErrorKind::NetworkUnreachable,
            io::ErrorKind::HostUnreachable,
        ] {
            let err = wrap(Box::new(io::Error::new(kind, "socket error")));
            assert!(is_error_chain_offline(&err), "expected offline=true for {kind:?}");
        }

        for rejected_kind in [
            io::ErrorKind::ConnectionRefused,
            io::ErrorKind::ConnectionReset,
            io::ErrorKind::ConnectionAborted,
            io::ErrorKind::TimedOut,
        ] {
            let err = NestedTestError {
                msg: "error sending request".to_owned(),
                source: Some(Box::new(NestedTestError {
                    msg: "dns error".to_owned(),
                    source: Some(Box::new(io::Error::new(rejected_kind, "transient"))),
                })),
            };
            assert!(
                !is_error_chain_offline(&err),
                "expected offline=false when {rejected_kind:?} is in chain"
            );
        }

        let plain = NestedTestError {
            msg: "error sending request".to_owned(),
            source: None,
        };
        assert!(!is_error_chain_offline(&plain));
    }

    #[test]
    fn transfer_error_from_reqwest_refused_port_preserves_cause_and_stays_online() -> Result<()> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let addr = listener.local_addr()?;
        drop(listener);

        let client = direct_test_client(Duration::from_secs(5));
        let url = reqwest::Url::parse(&format!(
            "http://alice:s3cr3t@{addr}/artifact.jar#oauth_token=xyz"
        ))?;
        let req_err = client.get(url.as_str()).send().unwrap_err();
        let clean = req_err.without_url();
        assert!(!is_error_chain_offline(&clean));

        let req_err = client.get(url.as_str()).send().unwrap_err();
        let transfer_err = TransferError::from_reqwest(Some(&url), req_err);
        assert!(!transfer_err.is_network_offline);
        assert!(!transfer_err.is_cancelled);
        assert!(transfer_err.http_status.is_none());
        assert_eq!(transfer_err.url_for_display, format!("http://{addr}/artifact.jar"));

        let lower = transfer_err.message.to_ascii_lowercase();
        assert!(lower.contains("error sending request"));
        assert!(
            transfer_err.message.len() > "error sending request".len(),
            "expected source cause in message, got {:?}",
            transfer_err.message
        );
        assert!(
            lower.contains("tcp connect error") || lower.contains("refused"),
            "expected connection refused cause in message, got {:?}",
            transfer_err.message
        );
        assert!(!transfer_err.message.contains("alice"));
        assert!(!transfer_err.message.contains("s3cr3t"));
        assert!(!transfer_err.message.contains("oauth_token"));
        Ok(())
    }

    #[test]
    fn transfer_error_from_reqwest_dns_failure_marks_offline_and_scrubs_source_urls() -> Result<()> {
        let client = direct_test_client_builder(Duration::from_secs(5))
            .dns_resolver(Arc::new(FailingDnsResolver {
                message: "failed to lookup address information for http://bob:hunter2@offline.invalid/mod.jar#secret_frag: Name or service not known",
            }))
            .build()?;
        let url = reqwest::Url::parse("http://alice:s3cr3t@offline.invalid/mod.jar#oauth_token=xyz")?;

        let req_err = client.get(url.as_str()).send().unwrap_err();
        let clean = req_err.without_url();
        assert!(is_error_chain_offline(&clean));

        let req_err = client.get(url.as_str()).send().unwrap_err();
        let transfer_err = TransferError::from_reqwest(Some(&url), req_err);

        assert!(transfer_err.is_network_offline);
        assert!(!transfer_err.is_cancelled);
        assert_eq!(transfer_err.url_for_display, "http://offline.invalid/mod.jar");
        let lower = transfer_err.message.to_ascii_lowercase();
        assert!(lower.contains("dns error"), "got {:?}", transfer_err.message);
        assert!(lower.contains("lookup address"), "got {:?}", transfer_err.message);
        assert!(!transfer_err.message.contains("alice"));
        assert!(!transfer_err.message.contains("s3cr3t"));
        assert!(!transfer_err.message.contains("oauth_token"));
        assert!(!transfer_err.message.contains("bob"));
        assert!(!transfer_err.message.contains("hunter2"));
        assert!(!transfer_err.message.contains("secret_frag"));
        assert!(
            transfer_err
                .message
                .contains("http://offline.invalid/mod.jar: Name or service not known"),
            "got {:?}",
            transfer_err.message
        );
        Ok(())
    }

    #[test]
    fn run_download_job_skips_prompt_retry_when_all_network_offline() -> Result<()> {
        let progress = crate::system::progress::TaskProgress::noop();
        let client = direct_test_client_builder(Duration::from_secs(5))
            .dns_resolver(Arc::new(FailingDnsResolver {
                message: "failed to lookup address information: Temporary failure in name resolution",
            }))
            .build()?;
        let items = [reqwest::Url::parse(
            "http://alice:s3cr3t@offline.invalid/mod.jar#oauth_token=xyz",
        )?];
        let err = run_download_job(
            &items,
            DownloadJobOptions {
                job_name: "Offline",
                workers: 1,
                max_tries: 0,
                ask_retry: true,
            },
            Some(&progress),
            progress.cancelled_flag(),
            |u| Some(u.clone()),
            |url, _, _| {
                client
                    .get(url.as_str())
                    .send()
                    .map_err(|e| TransferError::from_reqwest(Some(url), e))?;
                Ok(())
            },
        )
        .unwrap_err();
        assert!(progress.snapshot().retry_prompt.is_none());
        let err_msg = err.to_string();
        assert!(
            err_msg.contains("Temporary failure in name resolution"),
            "expected underlying DNS cause in error message, got {err_msg:?}"
        );
        assert!(!err_msg.contains("alice"));
        assert!(!err_msg.contains("s3cr3t"));
        assert!(!err_msg.contains("oauth_token"));
        Ok(())
    }

    #[test]
    fn stream_to_writer_interrupts_when_step_task_progress_aborts_with_independent_cancel_flag()
    -> Result<()> {
        use crate::system::progress::{TaskProgress, TaskStepState};

        let listener = TcpListener::bind("127.0.0.1:0")?;
        let addr = listener.local_addr()?;
        let (abort_tx, abort_rx) = mpsc::channel::<()>();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut reader = std::io::BufReader::new(&mut stream);
            let mut line = String::new();
            while std::io::BufRead::read_line(&mut reader, &mut line).unwrap() > 0 {
                if line == "\r\n" {
                    break;
                }
                line.clear();
            }
            let chunk1 = vec![b'x'; 2048];
            let total = chunk1.len() + 2048;
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {total}\r\nConnection: close\r\n\r\n"
            )
            .unwrap();
            stream.write_all(&chunk1).unwrap();
            stream.flush().unwrap();
            let _ = abort_rx.recv_timeout(Duration::from_secs(5));
            let _ = stream.write_all(&[b'y'; 2048]);
            let _ = stream.flush();
        });

        let client = direct_test_client(Duration::from_secs(5));
        let response = client.get(format!("http://{addr}/stream.bin")).send()?;
        let independent_cancel = AtomicBool::new(false);
        let progress = TaskProgress::noop();
        let step = progress.begin_step("Requesting http://example.test/stream.bin");

        struct AbortingWriter<'a> {
            buf: Vec<u8>,
            progress: &'a TaskProgress,
            abort_tx: Option<mpsc::Sender<()>>,
        }
        impl Write for AbortingWriter<'_> {
            fn write(&mut self, data: &[u8]) -> io::Result<usize> {
                self.buf.extend_from_slice(data);
                if !self.buf.is_empty() {
                    self.progress.abort();
                    if let Some(tx) = self.abort_tx.take() {
                        let _ = tx.send(());
                    }
                }
                Ok(data.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }

        let mut writer = AbortingWriter {
            buf: Vec::new(),
            progress: &progress,
            abort_tx: Some(abort_tx),
        };
        let err = stream_to_writer(
            response,
            &mut writer,
            1024 * 1024,
            Some(4096),
            None,
            Some(&independent_cancel),
            Some(&step),
        )
        .unwrap_err();
        step.finish_err();
        server.join().unwrap();

        assert!(!independent_cancel.load(Ordering::Relaxed));
        assert!(progress.is_cancelled());
        assert!(err.to_string().contains("cancelled"));
        assert_eq!(progress.snapshot().steps[0].state, TaskStepState::Failed);
        Ok(())
    }

    #[test]
    fn run_download_job_single_item_retry_keeps_single_step_and_resets_global_progress()
    -> Result<()> {
        let progress = crate::system::progress::TaskProgress::noop();
        let p_ui = Arc::clone(&progress);
        let ui_thread = thread::spawn(move || {
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            loop {
                let snap = p_ui.snapshot();
                if let Some(prompt) = snap.retry_prompt {
                    assert!(!snap.is_multi_step);
                    assert_eq!(prompt.attempt, 2);
                    assert_eq!(prompt.total_requests, 1);
                    p_ui.resolve_retry(crate::system::progress::RetryDecision::Retry);
                    break;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "timed out waiting for single-item retry prompt"
                );
                thread::sleep(Duration::from_millis(5));
            }
        });

        let attempts = AtomicUsize::new(0);
        let items = [reqwest::Url::parse("https://example.invalid/single.jar")?];
        run_download_job(
            &items,
            DownloadJobOptions {
                job_name: "Single Retry",
                workers: 1,
                max_tries: 1,
                ask_retry: true,
            },
            Some(&progress),
            progress.cancelled_flag(),
            |u| Some(u.clone()),
            |url, step, _| {
                let attempt = attempts.fetch_add(1, Ordering::Relaxed) + 1;
                let snap_at_start = progress.snapshot();
                assert!(
                    !snap_at_start.is_multi_step,
                    "single-item retry attempt {attempt} must stay single-step"
                );
                if attempt > 1 {
                    assert_eq!(snap_at_start.details, "");
                    assert_eq!(snap_at_start.current, 0);
                    assert_eq!(snap_at_start.total, None);
                }
                if attempt <= 2 {
                    step.record_transfer_progress(512, Some(1024), Duration::from_millis(50));
                    return Err(TransferError::from_http_status(
                        Some(url),
                        reqwest::StatusCode::INTERNAL_SERVER_ERROR,
                        None,
                    ));
                }
                step.record_transfer_progress(256, Some(256), Duration::from_millis(50));
                Ok(())
            },
        )?;
        ui_thread.join().unwrap();

        assert_eq!(attempts.load(Ordering::Relaxed), 3);
        let final_snap = progress.snapshot();
        assert!(!final_snap.is_multi_step);
        assert_eq!(final_snap.current, 256);
        assert_eq!(final_snap.total, Some(256));
        assert_eq!(final_snap.steps.len(), 3);
        Ok(())
    }

    #[test]
    fn test_config_guard_ignores_concurrent_default_configure_and_resets_on_drop() {
        {
            let _http: crate::system::http::HttpConfigTestGuard = test_config_guard();
            let custom = HttpConfig::from_settings("None", "", 0, "", "", 45)
                .with_transfer_limits(4, 12);
            configure(custom);
            assert_eq!(configured_retry_limit(), 4);
            assert_eq!(configured_concurrent_downloads(), 12);

            thread::spawn(|| {
                configure(HttpConfig::default());
            })
            .join()
            .unwrap();

            assert_eq!(configured_retry_limit(), 4);
            assert_eq!(configured_concurrent_downloads(), 12);
        }

        let _http = test_config_guard();
        assert_eq!(read_pool().config, HttpConfig::default());
    }
}
