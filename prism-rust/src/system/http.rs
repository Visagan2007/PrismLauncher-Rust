//! Centralized HTTP client pooling, proxy validation, timeout configuration,
//! and bounded response reading.

use std::io::{self, Read};
use std::net::Ipv6Addr;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex, RwLock, mpsc};
use std::thread;
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use reqwest::blocking::{Client, ClientBuilder, Response};

const DEFAULT_TIMEOUT_SECS: u64 = 15;
const MIN_TIMEOUT_SECS: u64 = 1;
const MAX_TIMEOUT_SECS: u64 = 600;
const MIN_ASSET_TIMEOUT_SECS: u64 = 30;
const MAX_CONNECT_TIMEOUT_SECS: u64 = 15;
const MAX_PREALLOC_BYTES: u64 = 1024 * 1024;
const READ_CHUNK_SIZE: usize = 16 * 1024;
pub(crate) const DEFAULT_DOWNLOAD_WORKERS: usize = 6;

/// Runs independent transfers with bounded concurrency. Progress is delivered
/// in completion order on the calling thread.
pub(crate) fn download_batch<T: Sync>(
    items: &[T],
    workers: usize,
    transfer: impl Fn(&T) -> Result<()> + Sync,
    mut progress: impl FnMut(usize),
) -> Result<()> {
    let workers = workers.clamp(1, 50).min(items.len());
    if workers <= 1 {
        for (index, item) in items.iter().enumerate() {
            transfer(item)?;
            progress(index + 1);
        }
        return Ok(());
    }

    let next = AtomicUsize::new(0);
    let failed = AtomicBool::new(false);
    let (completed, receiver) = mpsc::channel();
    thread::scope(|scope| {
        let mut jobs = Vec::with_capacity(workers);
        for _ in 0..workers {
            let completed = completed.clone();
            let (next, failed, transfer) = (&next, &failed, &transfer);
            jobs.push(scope.spawn(move || -> Result<()> {
                while !failed.load(Ordering::Relaxed) {
                    let Some(item) = items.get(next.fetch_add(1, Ordering::Relaxed)) else {
                        break;
                    };
                    if let Err(error) = transfer(item) {
                        failed.store(true, Ordering::Relaxed);
                        return Err(error);
                    }
                    let _ = completed.send(());
                }
                Ok(())
            }));
        }
        drop(completed);
        for (index, ()) in receiver.into_iter().enumerate() {
            progress(index + 1);
        }
        let mut first_error = None;
        for job in jobs {
            let result = job
                .join()
                .unwrap_or_else(|_| Err(anyhow::anyhow!("Download worker panicked")));
            if let Err(error) = result {
                first_error.get_or_insert(error);
            }
        }
        first_error.map_or(Ok(()), Err)
    })
}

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
}

impl Default for HttpConfig {
    fn default() -> Self {
        Self {
            proxy_mode: ProxyMode::System,
            proxy_addr: String::new(),
            proxy_port: 0,
            proxy_user: String::new(),
            proxy_pass: String::new(),
            timeout_secs: DEFAULT_TIMEOUT_SECS,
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
        let proxy_mode = if trimmed_type.eq_ignore_ascii_case("none") {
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
        }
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

/// Updates the process-wide HTTP configuration and invalidates pooled clients if changed.
pub fn configure(config: HttpConfig) {
    write_pool().configure(config);
}

/// Returns the generation counter for the active HTTP configuration.
pub(crate) fn config_generation() -> u64 {
    read_pool().generation
}

/// Returns the configured base HTTP request timeout.
pub(crate) fn configured_timeout() -> Duration {
    Duration::from_secs(read_pool().config.timeout_secs.max(MIN_TIMEOUT_SECS))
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

/// Builds a non-pooled blocking HTTP client with the specified total request timeout.
pub fn streaming_client(timeout: Duration) -> Result<Client> {
    client_builder(timeout)?
        .build()
        .context("Initialize streaming HTTP client")
}

/// Creates a preconfigured [`ClientBuilder`] using the centralized User-Agent, timeout, and proxy settings.
pub fn client_builder(timeout: Duration) -> Result<ClientBuilder> {
    read_pool().client_builder(timeout)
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
    mut reader: impl Read,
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
    let mut chunk = [0_u8; READ_CHUNK_SIZE];
    loop {
        check_cancelled(cancelled)?;
        let read = match reader.read(&mut chunk) {
            Ok(0) => break,
            Ok(count) => count,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            // Reduce IO errors to their kind so request or redirect URLs never leak into UI messages.
            Err(error) => bail!("Could not read the HTTP response ({:?})", error.kind()),
        };
        let _next_len = bytes
            .len()
            .checked_add(read)
            .filter(|&len| (len as u64) <= limit)
            .ok_or_else(|| anyhow::anyhow!("Response exceeds the {limit}-byte size limit"))?;
        bytes.extend_from_slice(&chunk[..read]);
    }
    check_cancelled(cancelled)?;
    Ok(bytes)
}

fn check_cancelled(cancelled: Option<&AtomicBool>) -> Result<()> {
    ensure!(
        !cancelled.is_some_and(|flag| flag.load(Ordering::Relaxed)),
        "HTTP request cancelled"
    );
    Ok(())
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
        if self.config != config {
            self.config = config;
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
        let timeout = Duration::from_secs(self.config.timeout_secs.max(MIN_ASSET_TIMEOUT_SECS));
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
            .user_agent(crate::build_config::user_agent())
            .connect_timeout(connect_timeout)
            .timeout(timeout);

        match self.config.proxy_mode {
            ProxyMode::System => {}
            ProxyMode::None => {
                builder = builder.no_proxy();
            }
            ProxyMode::Socks5 => {
                bail!(
                    "SOCKS5 proxies are not supported; select HTTP, None, or Use system settings."
                );
            }
            ProxyMode::Http => {
                let proxy = build_http_proxy(&self.config)?;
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

fn build_http_proxy(config: &HttpConfig) -> Result<reqwest::Proxy> {
    let host = config.proxy_addr.trim();
    ensure!(!host.is_empty(), "HTTP proxy address cannot be empty");
    ensure!(
        !host.chars().any(char::is_whitespace)
            && !host.chars().any(char::is_control)
            && !host.contains(['@', '/', '\\', '?', '#']),
        "HTTP proxy address contains invalid characters"
    );

    let formatted_host = if host.parse::<Ipv6Addr>().is_ok() {
        format!("[{host}]")
    } else if host.starts_with('[') && host.ends_with(']') {
        let inner = &host[1..host.len() - 1];
        ensure!(
            inner.parse::<Ipv6Addr>().is_ok(),
            "HTTP proxy IPv6 address is invalid"
        );
        host.to_owned()
    } else {
        ensure!(
            !host.contains(':'),
            "HTTP proxy address must be a host or IP without a scheme or port"
        );
        host.to_owned()
    };

    let url_str = if config.proxy_port == 0 {
        format!("http://{formatted_host}")
    } else {
        format!("http://{formatted_host}:{}", config.proxy_port)
    };
    let parsed = reqwest::Url::parse(&url_str)
        .with_context(|| format!("Invalid HTTP proxy URL '{url_str}'"))?;
    ensure!(
        parsed.scheme() == "http"
            && parsed.has_host()
            && parsed.username().is_empty()
            && parsed.password().is_none()
            && parsed.path() == "/"
            && parsed.query().is_none()
            && parsed.fragment().is_none()
            && (config.proxy_port != 0 || parsed.port().is_none()),
        "Invalid HTTP proxy address '{host}'"
    );

    let mut proxy = reqwest::Proxy::all(parsed).context("Configure HTTP proxy")?;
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

    static GLOBAL_CONFIG_LOCK: Mutex<()> = Mutex::new(());

    struct ResetHttpGuard;
    impl Drop for ResetHttpGuard {
        fn drop(&mut self) {
            configure(HttpConfig::default());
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
    fn socks5_proxy_returns_explicit_unsupported_error() {
        let pool = HttpPool::new(HttpConfig {
            proxy_mode: ProxyMode::Socks5,
            proxy_addr: "127.0.0.1".into(),
            proxy_port: 1080,
            ..Default::default()
        });
        let err = pool
            .client_builder(Duration::from_secs(15))
            .expect_err("SOCKS5 proxy must return an error");
        let msg = err.to_string().to_ascii_lowercase();
        assert!(msg.contains("socks5"), "unexpected error: {err}");
        assert!(msg.contains("not supported") || msg.contains("unsupported"));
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

        let _lock = GLOBAL_CONFIG_LOCK.lock().unwrap();
        let _guard = ResetHttpGuard;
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
}
