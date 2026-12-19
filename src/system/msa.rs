use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use jiff::{Timestamp, fmt::rfc2822};
use rand::Rng as _;
use reqwest::StatusCode;
use reqwest::blocking::{Client, Response};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::build_config::endpoints;
use crate::skins::model::{decode_skin_bytes, load_skin_image};
use crate::skins::requests::{normalize_minecraft_texture_url, parse_minecraft_profile_msa};
use crate::system::auth::{
    Account, AccountCape, AccountSkin, AccountState, AccountType, MinecraftEntitlement, StoredToken,
    Validity, msa_skin_cache_path,
};
use crate::system::http::{HttpConfig, read_limited_bytes, streaming_client};
use crate::system::progress::TaskProgress;

const MSA_SCOPE: &str = "XboxLive.SignIn XboxLive.offline_access";
const MAX_MSA_RESPONSE_BYTES: u64 = 4 * 1024 * 1024;
const MAX_LOOPBACK_REQUEST_BYTES: usize = 32 * 1024;
const MAX_HTTP_429_RETRIES: u32 = 4;
const MAX_HTTP_429_DELAY_SECS: u64 = 60;
const MAX_DEVICE_CODE_ROTATIONS: u32 = 8;
const TWENTY_FOUR_HOURS_SECS: i64 = 24 * 3600;
const OAUTH_LOOPBACK_TIMEOUT: Duration = Duration::from_secs(15 * 60);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MsaFailureKind {
    Offline,
    ServerUnavailable,
    Disabled,
    FailedSoft,
    FailedHard,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MsaStepError {
    pub kind: MsaFailureKind,
    pub message: String,
    pub network_error: bool,
}

impl MsaStepError {
    fn canceled() -> Self {
        Self {
            kind: MsaFailureKind::FailedSoft,
            message: "Authentication canceled.".into(),
            network_error: false,
        }
    }

    fn offline(message: impl Into<String>) -> Self {
        Self {
            kind: MsaFailureKind::Offline,
            message: message.into(),
            network_error: true,
        }
    }

    fn server_unavailable(message: impl Into<String>) -> Self {
        Self { kind: MsaFailureKind::ServerUnavailable, ..Self::offline(message) }
    }

    fn disabled(message: impl Into<String>) -> Self {
        Self {
            kind: MsaFailureKind::Disabled,
            message: message.into(),
            network_error: false,
        }
    }

    fn soft(message: impl Into<String>) -> Self {
        Self {
            kind: MsaFailureKind::FailedSoft,
            message: message.into(),
            network_error: false,
        }
    }

    fn hard(message: impl Into<String>) -> Self {
        Self {
            kind: MsaFailureKind::FailedHard,
            message: message.into(),
            network_error: false,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum MsaProgress {
    BrowserUrlReady(String),
    DeviceCodeReady {
        verification_uri: String,
        user_code: String,
        expires_in: u64,
    },
    Status(String),
}

#[derive(Deserialize)]
struct OAuthTokenResponse {
    #[serde(default)]
    access_token: String,
    #[serde(default)]
    refresh_token: String,
    #[serde(default)]
    expires_in: i64,
    #[serde(default)]
    error: String,
    #[serde(default)]
    error_description: String,
}

#[derive(Deserialize)]
struct DeviceCodeResponse {
    #[serde(default)]
    device_code: String,
    #[serde(default)]
    user_code: String,
    #[serde(default)]
    verification_uri: String,
    #[serde(default)]
    expires_in: u64,
    #[serde(default)]
    interval: u64,
    #[serde(default)]
    error: String,
    #[serde(default)]
    error_description: String,
}

fn now_unix_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

fn sleep_interruptible(cancelled: &AtomicBool, duration: Duration) -> Result<(), MsaStepError> {
    let started = Instant::now();
    loop {
        if cancelled.load(Ordering::Relaxed) {
            return Err(MsaStepError::canceled());
        }
        let remaining = duration.saturating_sub(started.elapsed());
        if remaining.is_zero() {
            return Ok(());
        }
        thread::sleep(remaining.min(Duration::from_millis(50)));
    }
}

fn random_urlsafe_token(byte_len: usize) -> String {
    let mut bytes = vec![0u8; byte_len];
    rand::rng().fill_bytes(&mut bytes);
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

fn parse_retry_after_secs(header: &str, now_unix: i64) -> Option<u64> {
    let trimmed = header.trim();
    if let Ok(secs) = trimmed.parse::<u64>() {
        return Some(secs);
    }
    rfc2822::parse(trimmed)
        .ok()
        .map(|dt| u64::try_from(dt.timestamp().as_second().saturating_sub(now_unix).max(0)).unwrap_or(0))
}

pub(crate) fn request_with_retry(
    cancelled: &AtomicBool,
    mut send: impl FnMut() -> Result<Response, reqwest::Error>,
) -> Result<(StatusCode, Vec<u8>), MsaStepError> {
    for attempt in 0..=MAX_HTTP_429_RETRIES {
        if cancelled.load(Ordering::Relaxed) {
            return Err(MsaStepError::canceled());
        }
        let response = match send() {
            Ok(resp) => resp,
            Err(err) => {
                if cancelled.load(Ordering::Relaxed) {
                    return Err(MsaStepError::canceled());
                }
                return Err(MsaStepError::offline(format!("Network request failed: {}", err_summary(&err))));
            }
        };
        let status = response.status();
        if status == StatusCode::TOO_MANY_REQUESTS {
            if attempt >= MAX_HTTP_429_RETRIES {
                return Err(MsaStepError::soft("Rate limited by authentication server (HTTP 429)."));
            }
            let delay_secs = response
                .headers()
                .get(reqwest::header::RETRY_AFTER)
                .and_then(|v| v.to_str().ok())
                .and_then(|s| parse_retry_after_secs(s, now_unix_secs()))
                .unwrap_or_else(|| 10_u64.saturating_mul(1_u64 << attempt).min(MAX_HTTP_429_DELAY_SECS));
            if delay_secs > MAX_HTTP_429_DELAY_SECS {
                return Err(MsaStepError::soft("Authentication server retry delay exceeded limit."));
            }
            sleep_interruptible(cancelled, Duration::from_secs(delay_secs))?;
            continue;
        }
        let body = read_limited_bytes(response, MAX_MSA_RESPONSE_BYTES, Some(cancelled))
            .map_err(|err| {
                if cancelled.load(Ordering::Relaxed) {
                    MsaStepError::canceled()
                } else {
                    MsaStepError::offline(err.to_string())
                }
            })?;
        return Ok((status, body));
    }
    Err(MsaStepError::soft("Authentication request retries exhausted."))
}

fn err_summary(err: &reqwest::Error) -> &'static str {
    if err.is_timeout() {
        "connection timed out"
    } else if err.is_connect() {
        "could not connect to server"
    } else if err.is_body() || err.is_decode() {
        "invalid response payload"
    } else {
        "request transport error"
    }
}

fn escape_html(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

fn write_loopback_html(mut stream: TcpStream, status: &str, html: &str) {
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{html}",
        html.len()
    );
    let _ = stream.write_all(response.as_bytes());
    let _ = stream.flush();
}

fn read_loopback_target(stream: &mut TcpStream) -> Option<String> {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let _ = stream.set_nonblocking(false);
    let mut buf = Vec::with_capacity(4096);
    let mut chunk = [0u8; 4096];
    while buf.len() < MAX_LOOPBACK_REQUEST_BYTES {
        let max_read = (MAX_LOOPBACK_REQUEST_BYTES - buf.len()).min(chunk.len());
        match stream.read(&mut chunk[..max_read]) {
            Ok(0) => break,
            Ok(n) => {
                buf.extend_from_slice(&chunk[..n]);
                if buf.windows(4).any(|w| w == b"\r\n\r\n") {
                    break;
                }
            }
            Err(_) => break,
        }
    }
    let header = std::str::from_utf8(&buf).ok()?;
    let request_line = header.lines().next()?;
    let mut parts = request_line.split_whitespace();
    let method = parts.next()?;
    let target = parts.next()?;
    if !method.eq_ignore_ascii_case("GET") {
        return None;
    }
    Some(target.to_owned())
}

fn stored_token_from_oauth(rsp: OAuthTokenResponse) -> Result<StoredToken, MsaStepError> {
    if rsp.access_token.trim().is_empty() {
        let msg = if !rsp.error_description.trim().is_empty() {
            rsp.error_description
        } else if !rsp.error.trim().is_empty() {
            rsp.error
        } else {
            "Microsoft token response omitted access_token.".into()
        };
        return Err(MsaStepError::hard(msg));
    }
    let now = now_unix_secs();
    Ok(StoredToken {
        issue_instant: now,
        not_after: if rsp.expires_in > 0 {
            now.saturating_add(rsp.expires_in)
        } else {
            0
        },
        token: rsp.access_token,
        refresh_token: rsp.refresh_token,
        extra: BTreeMap::new(),
        validity: Validity::Certain,
    })
}

pub(crate) fn acquire_msa_token_browser(
    client: &Client,
    client_id: &str,
    cancelled: &AtomicBool,
    notify: &mut impl FnMut(MsaProgress),
) -> Result<StoredToken, MsaStepError> {
    let listener = TcpListener::bind("127.0.0.1:0")
        .map_err(|e| MsaStepError::soft(format!("Could not start local login callback listener: {e}")))?;
    listener
        .set_nonblocking(true)
        .map_err(|e| MsaStepError::soft(format!("Could not configure callback listener: {e}")))?;
    let port = listener
        .local_addr()
        .map_err(|e| MsaStepError::soft(format!("Could not read callback port: {e}")))?
        .port();
    let redirect_uri = format!("http://127.0.0.1:{port}");
    let code_verifier = random_urlsafe_token(48);
    let code_challenge = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .encode(Sha256::digest(code_verifier.as_bytes()));
    let state = random_urlsafe_token(24);

    let mut auth_url = reqwest::Url::parse(&endpoints::msa_authorize_url())
        .map_err(|e| MsaStepError::soft(format!("Invalid MSA authorize URL: {e}")))?;
    auth_url
        .query_pairs_mut()
        .append_pair("client_id", client_id)
        .append_pair("response_type", "code")
        .append_pair("redirect_uri", &redirect_uri)
        .append_pair("scope", MSA_SCOPE)
        .append_pair("prompt", "select_account")
        .append_pair("state", &state)
        .append_pair("code_challenge", &code_challenge)
        .append_pair("code_challenge_method", "S256");

    notify(MsaProgress::BrowserUrlReady(auth_url.to_string()));

    let deadline = Instant::now() + OAUTH_LOOPBACK_TIMEOUT;
    let code = loop {
        if cancelled.load(Ordering::Relaxed) {
            return Err(MsaStepError::canceled());
        }
        if Instant::now() >= deadline {
            return Err(MsaStepError::soft("Timed out waiting for Microsoft browser sign-in."));
        }
        match listener.accept() {
            Ok((mut stream, _)) => {
                let Some(target) = read_loopback_target(&mut stream) else {
                    if cancelled.load(Ordering::Relaxed) {
                        return Err(MsaStepError::canceled());
                    }
                    write_loopback_html(stream, "400 Bad Request", "<p>Invalid OAuth callback request.</p>");
                    continue;
                };
                if cancelled.load(Ordering::Relaxed) {
                    return Err(MsaStepError::canceled());
                }
                let parsed = if target.starts_with("http://") || target.starts_with("https://") {
                    reqwest::Url::parse(&target)
                } else {
                    reqwest::Url::parse(&format!("http://127.0.0.1{target}"))
                };
                let Ok(callback_url) = parsed else {
                    write_loopback_html(stream, "400 Bad Request", "<p>Invalid OAuth callback URL.</p>");
                    continue;
                };
                if callback_url.path() != "/" {
                    write_loopback_html(stream, "404 Not Found", "<p>Not found.</p>");
                    continue;
                }
                let query: BTreeMap<String, String> = callback_url.query_pairs().into_owned().collect();
                if query.is_empty() {
                    write_loopback_html(
                        stream,
                        "400 Bad Request",
                        "<p>Waiting for Microsoft authentication callback.</p>",
                    );
                    continue;
                }
                if query.get("state").map(String::as_str) != Some(state.as_str()) {
                    write_loopback_html(
                        stream,
                        "400 Bad Request",
                        "<p>Microsoft authentication failed: OAuth state mismatch.</p>",
                    );
                    return Err(MsaStepError::hard(
                        "Microsoft user authentication failed: OAuth state mismatch.",
                    ));
                }
                if let Some(err_code) = query.get("error") {
                    let message = query
                        .get("error_description")
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or(err_code)
                        .clone();
                    let safe = escape_html(&message);
                    write_loopback_html(
                        stream,
                        "400 Bad Request",
                        &format!("<p>Microsoft authentication failed: {safe}</p>"),
                    );
                    return Err(MsaStepError::hard(message));
                }
                let Some(code) = query.get("code").filter(|s| !s.trim().is_empty()).cloned() else {
                    write_loopback_html(
                        stream,
                        "400 Bad Request",
                        "<p>Microsoft authentication failed: missing authorization code.</p>",
                    );
                    return Err(MsaStepError::hard(
                        "Microsoft user authentication failed: missing authorization code.",
                    ));
                };
                let redirect_target = endpoints::msa_login_callback_url();
                let safe_href = escape_html(&redirect_target);
                let js_target = serde_json::to_string(&redirect_target).unwrap_or_else(|_| "\"\"".into());
                let html = format!(
                    "<!doctype html><html><head><meta http-equiv=\"Refresh\" content=\"0; URL={safe_href}\" /></head>\
                     <body><p>Login Successful, redirecting...</p><script>window.location.replace({js_target});</script></body></html>"
                );
                write_loopback_html(stream, "200 OK", &html);
                break code;
            }
            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(25));
            }
            Err(err) => {
                return Err(MsaStepError::soft(format!("OAuth callback listener failed: {err}")));
            }
        }
    };

    notify(MsaProgress::Status("Exchanging Microsoft authorization code...".into()));
    let token_url = endpoints::msa_token_url();
    let form = [
        ("client_id", client_id),
        ("code", code.as_str()),
        ("redirect_uri", redirect_uri.as_str()),
        ("grant_type", "authorization_code"),
        ("code_verifier", code_verifier.as_str()),
        ("scope", MSA_SCOPE),
    ];
    let (status, body) = request_with_retry(cancelled, || {
        client
            .post(&token_url)
            .header(reqwest::header::ACCEPT, "application/json")
            .form(&form)
            .send()
    })?;
    if status.is_server_error() {
        return Err(MsaStepError::server_unavailable(format!(
            "Microsoft token endpoint returned HTTP {status}."
        )));
    }
    let parsed: OAuthTokenResponse = serde_json::from_slice(&body)
        .map_err(|_| MsaStepError::hard("Microsoft authentication response could not be parsed."))?;
    stored_token_from_oauth(parsed)
}

fn device_retry_interval(interval_secs: u64, retry_after_secs: Option<u64>) -> u64 {
    interval_secs.saturating_add(5).max(retry_after_secs.unwrap_or(0))
}

pub(crate) fn acquire_msa_token_device_code(
    client: &Client,
    client_id: &str,
    cancelled: &AtomicBool,
    notify: &mut impl FnMut(MsaProgress),
) -> Result<StoredToken, MsaStepError> {
    let device_url = endpoints::msa_devicecode_url();
    let token_url = endpoints::msa_token_url();
    let mut rotations = 0_u32;
    loop {
        if cancelled.load(Ordering::Relaxed) {
            return Err(MsaStepError::canceled());
        }
        let dc_form = [("client_id", client_id), ("scope", MSA_SCOPE)];
        let (dc_status, dc_body) = request_with_retry(cancelled, || {
            client
                .post(&device_url)
                .header(reqwest::header::ACCEPT, "application/json")
                .form(&dc_form)
                .send()
        })?;
        if dc_status.is_server_error() {
            return Err(MsaStepError::server_unavailable(format!(
                "Device code request failed with HTTP {dc_status}."
            )));
        }
        let dc: DeviceCodeResponse = serde_json::from_slice(&dc_body)
            .map_err(|_| MsaStepError::hard("Device code response was invalid JSON."))?;
        if !dc.error.trim().is_empty() || !dc.error_description.trim().is_empty() {
            let msg = if !dc.error_description.trim().is_empty() {
                dc.error_description
            } else {
                dc.error
            };
            return Err(MsaStepError::hard(msg));
        }
        if dc.device_code.trim().is_empty()
            || dc.user_code.trim().is_empty()
            || dc.verification_uri.trim().is_empty()
            || dc.expires_in == 0
        {
            return Err(MsaStepError::hard(
                "Device code response missing required fields.".to_owned(),
            ));
        }

        let started_at = Instant::now();
        let expires_dur = Duration::from_secs(dc.expires_in);
        let wall_deadline = SystemTime::now().checked_add(expires_dur);
        let mut interval_secs = if dc.interval == 0 { 5 } else { dc.interval };
        let mut rate_limited_at = None;
        notify(MsaProgress::DeviceCodeReady {
            verification_uri: dc.verification_uri.clone(),
            user_code: dc.user_code.clone(),
            expires_in: dc.expires_in,
        });

        loop {
            let mono_remaining = expires_dur.saturating_sub(started_at.elapsed());
            let wall_remaining = wall_deadline
                .and_then(|end| end.duration_since(SystemTime::now()).ok())
                .unwrap_or(Duration::ZERO);
            let remaining = if wall_deadline.is_some() {
                mono_remaining.min(wall_remaining)
            } else {
                mono_remaining
            };
            if remaining < Duration::from_secs(interval_secs) {
                break;
            }
            sleep_interruptible(cancelled, Duration::from_secs(interval_secs))?;
            rate_limited_at = None;

            let poll_form = [
                ("client_id", client_id),
                ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
                ("device_code", dc.device_code.as_str()),
            ];
            let poll_resp = match client
                .post(&token_url)
                .header(reqwest::header::ACCEPT, "application/json")
                .form(&poll_form)
                .send()
            {
                Ok(resp) => resp,
                Err(err) => {
                    if cancelled.load(Ordering::Relaxed) {
                        return Err(MsaStepError::canceled());
                    }
                    if err.is_timeout() {
                        interval_secs = interval_secs.saturating_mul(2);
                    }
                    continue;
                }
            };
            let poll_status = poll_resp.status();
            let retry_after_secs = poll_resp
                .headers()
                .get(reqwest::header::RETRY_AFTER)
                .and_then(|v| v.to_str().ok())
                .and_then(|s| parse_retry_after_secs(s, now_unix_secs()));
            if poll_status == StatusCode::TOO_MANY_REQUESTS {
                interval_secs = device_retry_interval(interval_secs, retry_after_secs);
                rate_limited_at = Some(Instant::now());
                continue;
            }
            let Ok(poll_bytes) = read_limited_bytes(poll_resp, MAX_MSA_RESPONSE_BYTES, Some(cancelled)) else {
                if cancelled.load(Ordering::Relaxed) {
                    return Err(MsaStepError::canceled());
                }
                continue;
            };
            let parsed: OAuthTokenResponse = match serde_json::from_slice(&poll_bytes) {
                Ok(v) => v,
                Err(_) => {
                    if poll_status.is_server_error() || poll_status == StatusCode::REQUEST_TIMEOUT {
                        continue;
                    }
                    return Err(MsaStepError::hard("Device token response could not be parsed."));
                }
            };
            if !parsed.access_token.trim().is_empty() {
                return stored_token_from_oauth(parsed);
            }
            match parsed.error.as_str() {
                "authorization_pending" => continue,
                "slow_down" => {
                    interval_secs = device_retry_interval(interval_secs, retry_after_secs);
                    continue;
                }
                "expired_token" => break,
                "" if poll_status.is_server_error() || poll_status == StatusCode::REQUEST_TIMEOUT => continue,
                _ => {
                    let detail = if !parsed.error_description.trim().is_empty() {
                        parsed.error_description
                    } else if !parsed.error.trim().is_empty() {
                        parsed.error
                    } else {
                        format!("HTTP {poll_status}")
                    };
                    return Err(MsaStepError::hard(format!("Device Access failed: {detail}")));
                }
            }
        }
        if rotations == MAX_DEVICE_CODE_ROTATIONS {
            return Err(MsaStepError::hard("The Microsoft device code expired. Start sign-in again."));
        }
        if let Some(since) = rate_limited_at {
            let remaining = Duration::from_secs(interval_secs).saturating_sub(since.elapsed());
            sleep_interruptible(cancelled, remaining)?;
        }
        rotations += 1;
    }
}

pub(crate) fn refresh_msa_token(
    client: &Client,
    client_id: &str,
    account: &Account,
    cancelled: &AtomicBool,
) -> Result<StoredToken, MsaStepError> {
    if account.msa_client_id != client_id {
        return Err(MsaStepError::disabled(
            "Microsoft user authentication failed - client identification has changed.",
        ));
    }
    let refresh_token = account
        .msa_token
        .as_ref()
        .map(|t| t.refresh_token.trim())
        .unwrap_or_default();
    if refresh_token.is_empty() {
        return Err(MsaStepError::disabled(
            "Microsoft user authentication failed - refresh token is empty.",
        ));
    }
    let token_url = endpoints::msa_token_url();
    let form = [
        ("client_id", client_id),
        ("grant_type", "refresh_token"),
        ("refresh_token", refresh_token),
        ("scope", MSA_SCOPE),
    ];
    let (status, body) = request_with_retry(cancelled, || {
        client
            .post(&token_url)
            .header(reqwest::header::ACCEPT, "application/json")
            .form(&form)
            .send()
    })?;
    if status.is_server_error() {
        return Err(MsaStepError::server_unavailable(format!(
            "Failed to refresh token (HTTP {status})."
        )));
    }
    let parsed: OAuthTokenResponse = match serde_json::from_slice(&body) {
        Ok(val) => val,
        Err(_) => {
            return Err(if status == StatusCode::UNAUTHORIZED {
                MsaStepError::hard("Failed to refresh token.")
            } else {
                MsaStepError::soft("Failed to refresh token.")
            });
        }
    };
    if !parsed.access_token.trim().is_empty() {
        let mut token = stored_token_from_oauth(parsed)?;
        if token.refresh_token.trim().is_empty() {
            token.refresh_token = refresh_token.to_owned();
        }
        return Ok(token);
    }
    let detail = if !parsed.error_description.trim().is_empty() {
        parsed.error_description
    } else if !parsed.error.trim().is_empty() {
        parsed.error.clone()
    } else {
        "Failed to refresh token.".into()
    };
    if matches!(
        parsed.error.as_str(),
        "invalid_grant"
            | "interaction_required"
            | "unauthorized_client"
            | "login_required"
            | "consent_required"
            | "invalid_token"
    ) || status == StatusCode::UNAUTHORIZED
    {
        Err(MsaStepError::hard(detail))
    } else {
        Err(MsaStepError::soft(detail))
    }
}

#[derive(Clone, Debug)]
pub enum MsaFlowAction {
    LoginBrowser,
    LoginDeviceCode,
    Refresh(Box<Account>),
}

#[derive(Clone, Debug)]
pub struct AuthFlowOutcome {
    pub account: Account,
    pub state: AccountState,
    pub error: Option<String>,
    pub network_error: bool,
    pub server_unavailable: bool,
}

pub(crate) fn fetch_profile_and_skin(
    root: &Path,
    http: &HttpConfig,
    account: &mut Account,
    cancelled: &AtomicBool,
) -> Result<(), MsaStepError> {
    let client = build_client(http)?;
    fetch_profile_and_skin_with_client(root, &client, account, cancelled)
}

#[derive(Clone, Debug)]
pub enum MsaSkinSyncOp {
    Upload {
        png_bytes: Option<Vec<u8>>,
        model: crate::skins::model::SkinArmModel,
        cape_id: Option<String>,
    },
    Reset,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MsaSkinSyncError {
    pub message: String,
    pub hard_failure: bool,
    pub network_error: bool,
    pub server_unavailable: bool,
}

impl MsaSkinSyncError {
    fn canceled() -> Self {
        Self {
            message: "Skin update cancelled.".into(),
            hard_failure: false,
            network_error: false,
            server_unavailable: false,
        }
    }

    fn from_msg(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            hard_failure: false,
            network_error: false,
            server_unavailable: false,
        }
    }

    fn from_flow(outcome: &AuthFlowOutcome, fallback: impl Into<String>) -> Self {
        Self {
            message: outcome.error.clone().unwrap_or_else(|| fallback.into()),
            hard_failure: outcome.state == AccountState::Expired,
            network_error: outcome.network_error,
            server_unavailable: outcome.server_unavailable,
        }
    }
}

enum SkinOpError {
    Cancelled,
    Request(anyhow::Error),
}

pub fn execute_msa_skin_sync_with_progress(
    root: &Path,
    http: &HttpConfig,
    client_id: Option<&str>,
    account_key: &str,
    op: MsaSkinSyncOp,
    cancelled: &AtomicBool,
    progress: Option<&Arc<TaskProgress>>,
) -> Result<Account, MsaSkinSyncError> {
    execute_msa_skin_sync_with_client_and_progress(
        root,
        None,
        http,
        client_id,
        account_key,
        op,
        cancelled,
        progress,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn execute_msa_skin_sync_with_client_and_progress(
    root: &Path,
    client_override: Option<&Client>,
    http: &HttpConfig,
    client_id: Option<&str>,
    account_key: &str,
    op: MsaSkinSyncOp,
    cancelled: &AtomicBool,
    progress: Option<&Arc<TaskProgress>>,
) -> Result<Account, MsaSkinSyncError> {
    let cancelled_flag = progress.map_or(cancelled, |p| p.cancelled_flag());
    let is_cancelled =
        || cancelled.load(Ordering::Relaxed) || cancelled_flag.load(Ordering::Relaxed);

    if is_cancelled() {
        return Err(MsaSkinSyncError::canceled());
    }

    let mut account = crate::system::auth::accounts(root)
        .map_err(|e| MsaSkinSyncError::from_msg(format!("Failed reading accounts: {e:#}")))?
        .into_iter()
        .find(|a| a.matches_key(account_key))
        .ok_or_else(|| MsaSkinSyncError::from_msg("Microsoft account was not found."))?;

    let refresh_session =
        |acct: &Account, fallback: &str| -> Result<Account, MsaSkinSyncError> {
            if is_cancelled() {
                return Err(MsaSkinSyncError::canceled());
            }
            if let Some(p) = progress {
                p.set_status("Refreshing Microsoft session...");
            }
            let cid = client_id.ok_or_else(|| MsaSkinSyncError::from_msg(fallback))?;
            let refreshed = match client_override {
                Some(client) => execute_auth_flow_with_client(
                    root,
                    client,
                    cid,
                    MsaFlowAction::Refresh(Box::new(acct.clone())),
                    cancelled_flag,
                    |_| {},
                ),
                None => execute_auth_flow(
                    root,
                    http,
                    cid,
                    MsaFlowAction::Refresh(Box::new(acct.clone())),
                    cancelled_flag,
                    |_| {},
                ),
            };
            if is_cancelled() {
                return Err(MsaSkinSyncError::canceled());
            }
            if refreshed.state != AccountState::Online {
                if refreshed.state == AccountState::Expired {
                    let _ = crate::system::auth::clear_msa_tokens_on_hard_failure(
                        root,
                        acct.account_key(),
                    );
                }
                return Err(MsaSkinSyncError::from_flow(&refreshed, fallback));
            }
            // Persist newly rotated refresh/MC tokens immediately so downstream upload errors do not lose them.
            let saved = crate::system::auth::upsert_msa(root, refreshed.account).map_err(|e| {
                MsaSkinSyncError::from_msg(format!("Failed saving refreshed account session: {e:#}"))
            })?;
            Ok(saved)
        };

    let now = now_unix_secs();
    let needs_proactive_refresh = account.yggdrasil_token.as_ref().is_none_or(|t| {
        t.token.trim().is_empty()
            || (t.not_after > 0 && t.not_after <= now + 300)
            || (t.not_after <= 0
                && t.issue_instant > 0
                && t.issue_instant.saturating_add(TWENTY_FOUR_HOURS_SECS) <= now + 300)
    });
    if needs_proactive_refresh && client_id.is_some() {
        account = refresh_session(&account, "Failed refreshing Microsoft session.")?;
    }

    let mut skin_uploaded = false;
    let mut run_op = |token: &str| -> Result<(), SkinOpError> {
        let base_profile = endpoints::minecraft_profile_url();
        let base_profile = base_profile.trim_end_matches('/');
        match &op {
            MsaSkinSyncOp::Upload {
                png_bytes,
                model,
                cape_id,
            } => {
                if let Some(bytes) = png_bytes.as_ref().filter(|_| !skin_uploaded) {
                    if is_cancelled() {
                        return Err(SkinOpError::Cancelled);
                    }
                    if let Some(p) = progress {
                        p.set_status("Uploading skin...");
                    }
                    let res = match client_override {
                        Some(client) => crate::skins::requests::upload_skin_with_url_and_cancel(
                            client,
                            &format!("{base_profile}/skins"),
                            token,
                            bytes,
                            *model,
                            cancelled_flag,
                        ),
                        None => crate::skins::requests::upload_skin_with_cancel(
                            token,
                            bytes,
                            *model,
                            cancelled_flag,
                        ),
                    };
                    if let Err(e) = res {
                        return Err(if is_cancelled() {
                            SkinOpError::Cancelled
                        } else {
                            SkinOpError::Request(e)
                        });
                    }
                    skin_uploaded = true;
                }
                if let Some(cid) = cape_id {
                    if is_cancelled() {
                        return Err(SkinOpError::Cancelled);
                    }
                    if let Some(p) = progress {
                        p.set_status("Changing active cape...");
                    }
                    let res = match client_override {
                        Some(client) => {
                            crate::skins::requests::change_active_cape_with_url_and_cancel(
                                client,
                                &format!("{base_profile}/capes/active"),
                                token,
                                cid,
                                cancelled_flag,
                            )
                        }
                        None => crate::skins::requests::change_active_cape_with_cancel(
                            token,
                            cid,
                            cancelled_flag,
                        ),
                    };
                    if let Err(e) = res {
                        return Err(if is_cancelled() {
                            SkinOpError::Cancelled
                        } else {
                            SkinOpError::Request(e)
                        });
                    }
                }
                Ok(())
            }
            MsaSkinSyncOp::Reset => {
                if is_cancelled() {
                    return Err(SkinOpError::Cancelled);
                }
                if let Some(p) = progress {
                    p.set_status("Deleting active skin...");
                }
                let res = match client_override {
                    Some(client) => crate::skins::requests::delete_active_skin_with_url_and_cancel(
                        client,
                        &format!("{base_profile}/skins/active"),
                        token,
                        cancelled_flag,
                    ),
                    None => {
                        crate::skins::requests::delete_active_skin_with_cancel(token, cancelled_flag)
                    }
                };
                res.map_err(|e| {
                    if is_cancelled() {
                        SkinOpError::Cancelled
                    } else {
                        SkinOpError::Request(e)
                    }
                })
            }
        }
    };

    let token = account
        .yggdrasil_token
        .as_ref()
        .map(|t| t.token.clone())
        .filter(|t| !t.trim().is_empty())
        .ok_or_else(|| MsaSkinSyncError::from_msg("Missing Minecraft services token."))?;

    match run_op(&token) {
        Ok(()) => {}
        Err(SkinOpError::Cancelled) => return Err(MsaSkinSyncError::canceled()),
        Err(SkinOpError::Request(err)) => {
            let unauthorized = err.downcast_ref::<reqwest::Error>()
                .and_then(reqwest::Error::status) == Some(reqwest::StatusCode::UNAUTHORIZED);
            if unauthorized && client_id.is_some() {
                account = refresh_session(&account, &err.to_string())?;
                let retry_token = account
                    .yggdrasil_token
                    .as_ref()
                    .map(|t| t.token.clone())
                    .ok_or_else(|| {
                        MsaSkinSyncError::from_msg("Missing refreshed Minecraft token.")
                    })?;
                match run_op(&retry_token) {
                    Ok(()) => {}
                    Err(SkinOpError::Cancelled) => return Err(MsaSkinSyncError::canceled()),
                    Err(SkinOpError::Request(retry_err)) => {
                        return Err(MsaSkinSyncError::from_msg(retry_err.to_string()));
                    }
                }
            } else {
                return Err(MsaSkinSyncError::from_msg(err.to_string()));
            }
        }
    }

    if is_cancelled() {
        return Err(MsaSkinSyncError::canceled());
    }
    if let Some(p) = progress {
        p.set_status("Refreshing Minecraft profile...");
    }
    let fetch_res = match client_override {
        Some(client) => {
            fetch_profile_and_skin_with_client(root, client, &mut account, cancelled_flag)
        }
        None => fetch_profile_and_skin(root, http, &mut account, cancelled_flag),
    };
    if is_cancelled() {
        return Err(MsaSkinSyncError::canceled());
    }
    fetch_res.map_err(|e| MsaSkinSyncError {
        message: e.message,
        hard_failure: e.kind == MsaFailureKind::FailedHard,
        network_error: e.network_error,
        server_unavailable: e.kind == MsaFailureKind::ServerUnavailable,
    })?;
    crate::system::auth::upsert_msa(root, account).map_err(|e| {
        MsaSkinSyncError::from_msg(format!("Failed saving synced account profile: {e:#}"))
    })
}

pub(crate) fn fetch_profile_and_skin_with_client(
    root: &Path,
    client: &Client,
    account: &mut Account,
    cancelled: &AtomicBool,
) -> Result<(), MsaStepError> {
    let mc_token = account
        .yggdrasil_token
        .as_ref()
        .map(|t| t.token.as_str())
        .filter(|t| !t.trim().is_empty())
        .ok_or_else(|| MsaStepError::soft("Missing Minecraft services token."))?
        .to_owned();
    let prof_url = endpoints::minecraft_profile_url();
    let (status, body) = request_with_retry(cancelled, || {
        client
            .get(&prof_url)
            .header(reqwest::header::ACCEPT, "application/json")
            .bearer_auth(&mc_token)
            .send()
    })?;
    if status == StatusCode::NOT_FOUND {
        account.uuid.clear();
        account.username.clear();
        account.skin = None;
        account.capes.clear();
        return Ok(());
    }
    if is_offline_status(status) {
        return Err(MsaStepError::server_unavailable(format!(
            "Minecraft profile lookup failed with HTTP {status}."
        )));
    }
    if !status.is_success() {
        return Err(MsaStepError::soft(format!(
            "Minecraft profile lookup failed with HTTP {status}."
        )));
    }

    let profile = parse_minecraft_profile_msa(&body)
        .map_err(|e| MsaStepError::soft(format!("Could not parse Minecraft profile: {e}")))?;
    account.uuid = profile.id;
    account.username = profile.name;

    let capes_dir = root.join("skins").join("capes");
    account.capes = profile
        .capes
        .into_iter()
        .map(|cape| {
            let cape_file = crate::system::auth::cape_cache_filename(&cape.id);
            let local = capes_dir.join(&cape_file);
            AccountCape {
                path: if local.is_file() {
                    format!("capes/{cape_file}")
                } else {
                    String::new()
                },
                id: cape.id,
                alias: cape.alias,
                url: cape.url,
            }
        })
        .collect();

    let cache_path = msa_skin_cache_path(root, account.account_key());
    let skin_url = normalize_minecraft_texture_url(&profile.skin_url);
    let mut cached_path = None;
    if !skin_url.trim().is_empty()
        && let Ok((s_status, s_bytes)) = request_with_retry(cancelled, || client.get(&skin_url).send())
        && s_status.is_success()
        && decode_skin_bytes(&s_bytes).is_ok()
        && write_cached_png(&cache_path, &s_bytes).is_ok()
    {
        cached_path = Some(cache_path.to_string_lossy().into_owned());
    } else if !skin_url.is_empty()
        && let Some(previous) = &account.skin
        && normalize_minecraft_texture_url(&previous.url) == skin_url
        && let Some(path) = &previous.path
        && load_skin_image(Path::new(path)).is_ok()
    {
        cached_path = Some(path.clone());
    }
    account.skin = Some(AccountSkin {
        texture_id: profile.skin_id,
        name: String::new(),
        model: profile.skin_variant.as_api_str().to_owned(),
        url: skin_url,
        cape_id: profile.current_cape,
        path: cached_path,
    });
    Ok(())
}

pub fn execute_auth_flow(
    root: &Path,
    http: &HttpConfig,
    client_id: &str,
    action: MsaFlowAction,
    cancelled: &AtomicBool,
    notify: impl FnMut(MsaProgress),
) -> AuthFlowOutcome {
    match build_client(http) {
        Ok(client) => execute_auth_flow_with_client(root, &client, client_id, action, cancelled, notify),
        Err(err) => AuthFlowOutcome {
            account: Account::default(),
            state: AccountState::Errored,
            error: Some(err.message),
            network_error: err.network_error,
            server_unavailable: false,
        },
    }
}

pub(crate) fn execute_auth_flow_with_client(
    root: &Path,
    client: &Client,
    client_id: &str,
    action: MsaFlowAction,
    cancelled: &AtomicBool,
    mut notify: impl FnMut(MsaProgress),
) -> AuthFlowOutcome {
    let mut account = match &action {
        MsaFlowAction::LoginBrowser | MsaFlowAction::LoginDeviceCode => Account {
            id: Uuid::new_v4().simple().to_string(),
            account_type: AccountType::Msa,
            msa_client_id: client_id.to_owned(),
            ..Default::default()
        },
        MsaFlowAction::Refresh(existing) => (**existing).clone(),
    };

    let step_result = (|| -> Result<(), MsaStepError> {
        let msa_token = match action {
            MsaFlowAction::LoginBrowser => {
                notify(MsaProgress::Status("Logging in with Microsoft account...".into()));
                acquire_msa_token_browser(client, client_id, cancelled, &mut notify)?
            }
            MsaFlowAction::LoginDeviceCode => {
                notify(MsaProgress::Status("Waiting for Microsoft device code...".into()));
                acquire_msa_token_device_code(client, client_id, cancelled, &mut notify)?
            }
            MsaFlowAction::Refresh(_) => {
                notify(MsaProgress::Status("Refreshing Microsoft token...".into()));
                refresh_msa_token(client, client_id, &account, cancelled)?
            }
        };
        account.msa_client_id = client_id.to_owned();
        account.msa_token = Some(msa_token.clone());

        notify(MsaProgress::Status("Signing in with Xbox Live...".into()));
        let user_tok = xbox_user_auth(client, &msa_token.token, cancelled)?;
        account.user_token = Some(user_tok.clone());

        notify(MsaProgress::Status("Obtaining XSTS token for Minecraft...".into()));
        let xsts_tok = xbox_xsts_auth(client, &user_tok, cancelled)?;
        account.mojangservices_token = Some(xsts_tok.clone());

        notify(MsaProgress::Status("Logging into Minecraft services...".into()));
        let mc_tok = minecraft_launcher_login(client, &xsts_tok, cancelled)?;
        account.yggdrasil_token = Some(mc_tok);

        notify(MsaProgress::Status("Checking game ownership...".into()));
        fetch_entitlements(client, &mut account, cancelled);
        if cancelled.load(Ordering::Relaxed) {
            return Err(MsaStepError::canceled());
        }

        notify(MsaProgress::Status("Fetching Minecraft profile and skin...".into()));
        fetch_profile_and_skin_with_client(root, client, &mut account, cancelled)?;

        account.validity = Validity::Certain;
        Ok(())
    })();

    match step_result {
        Ok(()) => AuthFlowOutcome {
            account,
            state: AccountState::Online,
            error: None,
            network_error: false,
            server_unavailable: false,
        },
        Err(err) => {
            let state = match err.kind {
                MsaFailureKind::Offline | MsaFailureKind::ServerUnavailable => AccountState::Offline,
                MsaFailureKind::Disabled => AccountState::Disabled,
                MsaFailureKind::FailedSoft => AccountState::Errored,
                MsaFailureKind::FailedHard => {
                    if let Some(tok) = &mut account.msa_token {
                        tok.token.clear();
                        tok.refresh_token.clear();
                        tok.validity = Validity::None;
                    }
                    for tok in [
                        &mut account.user_token,
                        &mut account.mojangservices_token,
                        &mut account.yggdrasil_token,
                    ]
                    .into_iter()
                    .flatten()
                    {
                        tok.token.clear();
                        tok.validity = Validity::None;
                    }
                    account.validity = Validity::None;
                    AccountState::Expired
                }
            };
            AuthFlowOutcome {
                account,
                state,
                error: Some(err.message),
                network_error: err.network_error,
                server_unavailable: err.kind == MsaFailureKind::ServerUnavailable,
            }
        }
    }
}

fn is_offline_status(status: StatusCode) -> bool {
    status.is_server_error() || status == StatusCode::FORBIDDEN
}

fn parse_rfc3339_unix(value: &str) -> i64 {
    value.trim().parse::<Timestamp>()
        .map_or(0, |dt| dt.as_second())
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct XboxTokenResponse {
    #[serde(default)]
    issue_instant: String,
    #[serde(default)]
    not_after: String,
    #[serde(default)]
    token: String,
    #[serde(default)]
    display_claims: Option<XboxDisplayClaims>,
}

#[derive(Deserialize)]
struct XboxDisplayClaims {
    #[serde(default)]
    xui: Vec<BTreeMap<String, Value>>,
}

fn parse_x_token(bytes: &[u8]) -> Result<StoredToken, MsaStepError> {
    let parsed: XboxTokenResponse = serde_json::from_slice(bytes)
        .map_err(|_| MsaStepError::soft("Xbox Live authentication response could not be parsed."))?;
    if parsed.token.trim().is_empty() {
        return Err(MsaStepError::soft("Xbox Live authentication response omitted Token."));
    }
    let claims_list = parsed
        .display_claims
        .ok_or_else(|| MsaStepError::soft("Xbox Live response missing DisplayClaims.xui."))?
        .xui;
    if claims_list.is_empty() {
        return Err(MsaStepError::soft("Xbox Live response missing DisplayClaims.xui."));
    }
    let xui = claims_list
        .into_iter()
        .find(|entry| {
            entry
                .get("uhs")
                .and_then(Value::as_str)
                .is_some_and(|s| !s.trim().is_empty())
        })
        .ok_or_else(|| MsaStepError::soft("Xbox Live response missing uhs claim."))?;
    let mut extra = BTreeMap::new();
    for (k, v) in xui {
        if let Some(s) = v.as_str() {
            extra.insert(k, s.to_owned());
        }
    }
    Ok(StoredToken {
        issue_instant: parse_rfc3339_unix(&parsed.issue_instant),
        not_after: parse_rfc3339_unix(&parsed.not_after),
        token: parsed.token,
        refresh_token: String::new(),
        extra,
        validity: Validity::Certain,
    })
}

fn xbox_user_auth(
    client: &Client,
    msa_access_token: &str,
    cancelled: &AtomicBool,
) -> Result<StoredToken, MsaStepError> {
    let url = endpoints::xbox_user_auth_url();
    let payload = json!({
        "Properties": {
            "AuthMethod": "RPS",
            "SiteName": "user.auth.xboxlive.com",
            "RpsTicket": format!("d={msa_access_token}"),
        },
        "RelyingParty": "http://auth.xboxlive.com",
        "TokenType": "JWT"
    });
    let (status, body) = request_with_retry(cancelled, || {
        client
            .post(&url)
            .header(reqwest::header::ACCEPT, "application/json")
            .header("x-xbl-contract-version", "1")
            .json(&payload)
            .send()
    })?;
    if is_offline_status(status) {
        return Err(MsaStepError::server_unavailable(format!(
            "Xbox Live user authentication failed (HTTP {status})."
        )));
    }
    if !status.is_success() {
        return Err(MsaStepError::soft(format!(
            "Xbox Live user authentication failed (HTTP {status})."
        )));
    }
    parse_x_token(&body)
}

fn format_xsts_xerr(error_code: i64) -> String {
    match error_code {
        2148916233 => "This Microsoft account does not have an Xbox Live profile. Buy the game on https://www.minecraft.net/en-us/store/minecraft-java-edition first.".into(),
        2148916235 => "Xbox Live is not available in your country. You've been blocked.".into(),
        2148916238 => "This Microsoft account is underaged and is not linked to a family.\n\nPlease set up your account according to https://help.minecraft.net/hc/en-us/articles/4408968616077.".into(),
        2148916236 => "This Microsoft account requires proof of age to play. Please login to https://login.live.com/login.srf to provide proof of age.".into(),
        2148916237 => "This Microsoft account has reached its limit for playtime. This Microsoft account has been blocked from logging in.".into(),
        2148916227 => "This Microsoft account was banned by Xbox for violating one or more Community Standards for Xbox and is unable to be used.".into(),
        2148916229 => "This Microsoft account is currently restricted and your guardian has not given you permission to play online. Login to https://account.microsoft.com/family/ and have your guardian change your permissions.".into(),
        2148916234 => "This Microsoft account has not accepted Xbox's Terms of Service. Please login and accept them.".into(),
        other => format!("XSTS authentication ended with unrecognized error(s):\n\n{other}"),
    }
}

fn xbox_xsts_auth(
    client: &Client,
    user_token: &StoredToken,
    cancelled: &AtomicBool,
) -> Result<StoredToken, MsaStepError> {
    let url = endpoints::xbox_xsts_auth_url();
    let payload = json!({
        "Properties": {
            "SandboxId": "RETAIL",
            "UserTokens": [&user_token.token],
        },
        "RelyingParty": "rp://api.minecraftservices.com/",
        "TokenType": "JWT"
    });
    let (status, body) = request_with_retry(cancelled, || {
        client
            .post(&url)
            .header(reqwest::header::ACCEPT, "application/json")
            .header("x-xbl-contract-version", "1")
            .json(&payload)
            .send()
    })?;
    if status == StatusCode::UNAUTHORIZED {
        let obj: Value = serde_json::from_slice(&body).map_err(|e| {
            MsaStepError::soft(format!(
                "Cannot parse Mojang authorization error response as JSON: {e}"
            ))
        })?;
        let Some(code) = obj.get("XErr").and_then(|v| {
            v.as_i64()
                .or_else(|| v.as_u64().and_then(|u| i64::try_from(u).ok()))
        }) else {
            return Err(MsaStepError::soft(
                "XErr element is missing from Mojang authorization error response.",
            ));
        };
        return Err(MsaStepError::soft(format_xsts_xerr(code)));
    }
    if status == StatusCode::BAD_REQUEST
        && let Ok(obj) = serde_json::from_slice::<Value>(&body)
        && let Some(code) = obj.get("XErr").and_then(|v| {
            v.as_i64()
                .or_else(|| v.as_u64().and_then(|u| i64::try_from(u).ok()))
        })
    {
        return Err(MsaStepError::soft(format_xsts_xerr(code)));
    }
    if is_offline_status(status) {
        return Err(MsaStepError::server_unavailable(format!(
            "XSTS authentication failed (HTTP {status})."
        )));
    }
    if !status.is_success() {
        return Err(MsaStepError::soft(format!(
            "XSTS authentication failed (HTTP {status})."
        )));
    }
    let token = parse_x_token(&body)?;
    if token.extra.get("uhs") != user_token.extra.get("uhs") {
        return Err(MsaStepError::soft(
            "XSTS response uhs did not match Xbox Live user uhs.",
        ));
    }
    Ok(token)
}

#[derive(Deserialize)]
struct McLauncherLoginResponse {
    #[serde(default)]
    access_token: String,
    #[serde(default)]
    expires_in: i64,
}

fn minecraft_launcher_login(
    client: &Client,
    xsts_token: &StoredToken,
    cancelled: &AtomicBool,
) -> Result<StoredToken, MsaStepError> {
    let uhs = xsts_token
        .extra
        .get("uhs")
        .map(String::as_str)
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| MsaStepError::soft("XSTS token missing uhs claim."))?;
    let url = endpoints::minecraft_launcher_login_url();
    let payload = json!({
        "xtoken": format!("XBL3.0 x={uhs};{}", xsts_token.token),
        "platform": "PC_LAUNCHER"
    });
    let (status, body) = request_with_retry(cancelled, || {
        client
            .post(&url)
            .header(reqwest::header::ACCEPT, "application/json")
            .json(&payload)
            .send()
    })?;
    if is_offline_status(status) {
        return Err(MsaStepError::server_unavailable(format!(
            "Minecraft launcher login failed (HTTP {status})."
        )));
    }
    if !status.is_success() {
        return Err(MsaStepError::soft(format!(
            "Minecraft launcher login failed (HTTP {status})."
        )));
    }
    let parsed: McLauncherLoginResponse = serde_json::from_slice(&body)
        .map_err(|_| MsaStepError::soft("Minecraft launcher login response was invalid JSON."))?;
    if parsed.access_token.trim().is_empty() {
        return Err(MsaStepError::soft(
            "Minecraft launcher login omitted access_token.",
        ));
    }
    let now = now_unix_secs();
    Ok(StoredToken {
        issue_instant: now,
        not_after: if parsed.expires_in > 0 {
            now.saturating_add(parsed.expires_in)
        } else {
            0
        },
        token: parsed.access_token,
        refresh_token: String::new(),
        extra: BTreeMap::new(),
        validity: Validity::Certain,
    })
}

#[derive(Deserialize)]
struct EntitlementsResponse {
    #[serde(default)]
    items: Vec<EntitlementItem>,
}

#[derive(Deserialize)]
struct EntitlementItem {
    #[serde(default)]
    name: String,
}

fn fetch_entitlements(client: &Client, account: &mut Account, cancelled: &AtomicBool) {
    let Some(mc_token) = account
        .yggdrasil_token
        .as_ref()
        .map(|t| t.token.as_str())
        .filter(|t| !t.trim().is_empty())
    else {
        return;
    };
    let request_id = Uuid::new_v4().simple().to_string();
    let url = format!("{}?requestId={request_id}", endpoints::minecraft_entitlements_url());
    let Ok((status, body)) = request_with_retry(cancelled, || {
        client
            .get(&url)
            .header(reqwest::header::ACCEPT, "application/json")
            .bearer_auth(mc_token)
            .send()
    }) else {
        return;
    };
    if !status.is_success() {
        return;
    }
    let Ok(parsed) = serde_json::from_slice::<EntitlementsResponse>(&body) else {
        return;
    };
    let mut owns = false;
    let mut can_play = false;
    for item in parsed.items {
        if item.name == "product_minecraft" {
            owns = true;
        } else if item.name == "game_minecraft" {
            can_play = true;
        }
    }
    account.entitlement = MinecraftEntitlement {
        owns_minecraft: owns,
        can_play_minecraft: can_play,
        validity: Validity::Certain,
    };
}

fn write_cached_png(dest: &Path, bytes: &[u8]) -> anyhow::Result<()> {
    let parent = dest.parent().ok_or_else(|| anyhow::anyhow!("Invalid skin cache path"))?;
    fs::create_dir_all(parent)?;
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    temp.write_all(bytes)?;
    temp.as_file().flush()?;
    temp.persist(dest).map_err(|e| e.error)?;
    Ok(())
}

fn build_client(http: &HttpConfig) -> Result<Client, MsaStepError> {
    streaming_client(Duration::from_secs(http.timeout_secs.max(1)))
        .map_err(|e| MsaStepError::offline(format!("HTTP client initialization failed: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::build_config::tests::EnvVarGuard;
    use crate::system::http::{direct_test_client, direct_test_client_builder};
    use sha2::{Digest, Sha256};
    use std::collections::BTreeMap;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::{Arc, atomic::Ordering, mpsc};
    use std::time::Duration;

    fn read_http_request(stream: &mut std::net::TcpStream) -> (String, String, String) {
        stream.set_read_timeout(Some(Duration::from_secs(2))).ok();
        let mut buf = Vec::new();
        let mut chunk = [0u8; 1024];
        loop {
            match stream.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => {
                    buf.extend_from_slice(&chunk[..n]);
                    if let Some(hdr_end) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        let headers = String::from_utf8_lossy(&buf[..hdr_end]).to_string();
                        let content_len = headers
                            .lines()
                            .find_map(|l| {
                                let (k, v) = l.split_once(':')?;
                                k.trim()
                                    .eq_ignore_ascii_case("content-length")
                                    .then(|| v.trim().parse::<usize>().ok())
                                    .flatten()
                            })
                            .unwrap_or(0);
                        let total = hdr_end + 4 + content_len;
                        if buf.len() >= total {
                            let body = String::from_utf8_lossy(&buf[hdr_end + 4..total]).to_string();
                            let first_line = headers.lines().next().unwrap_or_default().to_string();
                            let target = first_line.split_whitespace().nth(1).unwrap_or("/").to_string();
                            return (first_line, target, body);
                        }
                    }
                }
                Err(_) => break,
            }
        }
        (String::new(), String::new(), String::new())
    }

    fn write_http_response(stream: &mut std::net::TcpStream, status: &str, body: &str) {
        let resp = format!(
            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let _ = stream.write_all(resp.as_bytes());
        let _ = stream.flush();
    }

    #[test]
    fn browser_oauth_rejects_state_mismatch_and_cancels_cleanly() {
        let token_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let token_port = token_listener.local_addr().unwrap().port();
        let tok_url = format!("http://127.0.0.1:{token_port}/token");
        let _env = EnvVarGuard::set_many(&[
            ("PRISM_MSA_AUTHORIZE_URL", Some("http://127.0.0.1:1/oauth2/v2.0/authorize")),
            ("PRISM_MSA_TOKEN_URL", Some(tok_url.as_str())),
            ("PRISM_MSA_LOGIN_CALLBACK_URL", Some("https://example.invalid/ok")),
        ]);

        // 1) Wrong CSRF state must be rejected without calling /token.
        let client = direct_test_client(Duration::from_secs(2));
        let cancelled = Arc::new(AtomicBool::new(false));
        let (url_tx, url_rx) = mpsc::channel();
        let client_clone = client.clone();
        let cancel_clone = Arc::clone(&cancelled);
        let worker = std::thread::spawn(move || {
            acquire_msa_token_browser(
                &client_clone,
                "c36a9fb6-4f2a-41ff-90bd-ae7cc92031eb",
                &cancel_clone,
                &mut |ev| {
                    if let MsaProgress::BrowserUrlReady(url) = ev {
                        let _ = url_tx.send(url);
                    }
                },
            )
        });
        let url_str = url_rx.recv_timeout(Duration::from_secs(3)).unwrap();
        let parsed = reqwest::Url::parse(&url_str).unwrap();
        let params: BTreeMap<String, String> = parsed.query_pairs().into_owned().collect();
        assert_eq!(params.get("code_challenge_method").map(String::as_str), Some("S256"));
        assert_eq!(params.get("prompt").map(String::as_str), Some("select_account"));
        let redirect_uri = params.get("redirect_uri").unwrap().clone();
        let bad_cb = format!("{redirect_uri}/?code=abc&state=wrong-state");
        let resp = client.get(&bad_cb).send().unwrap();
        assert_eq!(resp.status(), 400);
        let err = worker.join().unwrap().unwrap_err();
        assert_eq!(err.kind, MsaFailureKind::FailedHard);

        // 2) Cancel aborts blocked listener quickly.
        let (cancel_tx, cancel_rx) = mpsc::channel();
        let cancelled2 = Arc::new(AtomicBool::new(false));
        let c2 = Arc::clone(&cancelled2);
        let worker2 = std::thread::spawn(move || {
            let cli = direct_test_client(Duration::from_secs(2));
            acquire_msa_token_browser(&cli, "c36a9fb6-4f2a-41ff-90bd-ae7cc92031eb", &c2, &mut |ev| {
                if let MsaProgress::BrowserUrlReady(u) = ev {
                    let _ = cancel_tx.send(u);
                }
            })
        });
        let _ = cancel_rx.recv_timeout(Duration::from_secs(3)).unwrap();
        cancelled2.store(true, Ordering::Relaxed);
        let cancel_err = worker2.join().unwrap().unwrap_err();
        assert_eq!(cancel_err.kind, MsaFailureKind::FailedSoft);

        // 3) Happy path with PKCE verifier check + callback HTML redirect.
        let tok_thread = std::thread::spawn(move || {
            let (mut stream, _) = token_listener.accept().unwrap();
            let (_line, _path, body) = read_http_request(&mut stream);
            let form: BTreeMap<String, String> = reqwest::Url::parse(&format!("http://localhost/?{body}"))
                .unwrap()
                .query_pairs()
                .into_owned()
                .collect();
            let verifier = form.get("code_verifier").cloned().unwrap_or_default();
            let expected_challenge = base64::Engine::encode(
                &base64::engine::general_purpose::URL_SAFE_NO_PAD,
                Sha256::digest(verifier.as_bytes()),
            );
            write_http_response(
                &mut stream,
                "200 OK",
                &format!(r#"{{"access_token":"tok-{expected_challenge}","refresh_token":"ref-1","expires_in":3600}}"#),
            );
        });
        let (ok_tx, ok_rx) = mpsc::channel();
        let worker3 = std::thread::spawn(move || {
            let cli = direct_test_client(Duration::from_secs(2));
            let cancel = AtomicBool::new(false);
            acquire_msa_token_browser(&cli, "c36a9fb6-4f2a-41ff-90bd-ae7cc92031eb", &cancel, &mut |ev| {
                if let MsaProgress::BrowserUrlReady(u) = ev {
                    let _ = ok_tx.send(u);
                }
            })
        });
        let ok_url = reqwest::Url::parse(&ok_rx.recv_timeout(Duration::from_secs(3)).unwrap()).unwrap();
        let ok_params: BTreeMap<String, String> = ok_url.query_pairs().into_owned().collect();
        let challenge = ok_params.get("code_challenge").unwrap().clone();
        let cb_client = direct_test_client_builder(Duration::from_secs(2))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap();
        let cb_resp = cb_client
            .get(format!(
                "{}/?code=good-code&state={}",
                ok_params.get("redirect_uri").unwrap(),
                ok_params.get("state").unwrap()
            ))
            .send()
            .unwrap();
        assert_eq!(cb_resp.status(), 200);
        let html = cb_resp.text().unwrap();
        assert!(html.contains("https://example.invalid/ok"));
        let tok = worker3.join().unwrap().unwrap();
        tok_thread.join().unwrap();
        assert_eq!(tok.token, format!("tok-{challenge}"));
        assert_eq!(tok.refresh_token, "ref-1");
    }

    #[test]
    fn device_code_backoff_honors_long_delays() {
        assert_eq!(device_retry_interval(60, None), 65);
        assert_eq!(device_retry_interval(120, Some(1)), 125);
        assert_eq!(device_retry_interval(60, Some(300)), 300);
        assert_eq!(device_retry_interval(u64::MAX, None), u64::MAX);
    }

    #[test]
    fn device_code_stops_after_repeated_expiry_without_a_poll() {
        let srv = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/devicecode", srv.local_addr().unwrap());
        let _env = EnvVarGuard::set_many(&[
            ("PRISM_MSA_DEVICECODE_URL", Some(url.as_str())),
            ("PRISM_MSA_TOKEN_URL", Some(url.as_str())),
        ]);
        let server = thread::spawn(move || {
            for _ in 0..=MAX_DEVICE_CODE_ROTATIONS {
                let (mut connection, _) = srv.accept().unwrap();
                let (_, _, body) = read_http_request(&mut connection);
                assert!(!body.contains("grant_type"));
                write_http_response(
                    &mut connection,
                    "200 OK",
                    r#"{"device_code":"dev","user_code":"CODE","verification_uri":"https://www.microsoft.com/link","expires_in":1,"interval":2}"#,
                );
            }
        });
        let client = direct_test_client(Duration::from_secs(3));
        let error = acquire_msa_token_device_code(&client, "cid", &AtomicBool::new(false), &mut |_| {})
            .unwrap_err();
        server.join().unwrap();
        assert_eq!(error.kind, MsaFailureKind::FailedHard);
        assert!(error.message.contains("device code expired"));
    }

    #[test]
    fn device_code_polls_back_off_and_rotate_before_expiry() {
        let srv = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = srv.local_addr().unwrap();
        let dc_url = format!("http://{addr}/devicecode");
        let tok_url = format!("http://{addr}/token");
        let _env = EnvVarGuard::set_many(&[
            ("PRISM_MSA_DEVICECODE_URL", Some(dc_url.as_str())),
            ("PRISM_MSA_TOKEN_URL", Some(tok_url.as_str())),
        ]);

        let srv_handle = std::thread::spawn(move || {
            // An authorization-pending response followed by slow_down forces a new code.
            let (mut s1, _) = srv.accept().unwrap();
            let (_l, p, _b) = read_http_request(&mut s1);
            assert!(p.ends_with("/devicecode"));
            write_http_response(
                &mut s1,
                "200 OK",
                r#"{"device_code":"dev-1","user_code":"CODE-1","verification_uri":"https://www.microsoft.com/link","expires_in":4,"interval":1}"#,
            );

            // 2) First token poll -> authorization_pending
            let (mut s2, _) = srv.accept().unwrap();
            let (_l, p, b) = read_http_request(&mut s2);
            assert!(p.ends_with("/token"));
            assert!(b.contains("dev-1"));
            write_http_response(&mut s2, "400 Bad Request", r#"{"error":"authorization_pending"}"#);

            // 3) Slow down pushes interval += 5 (> remaining), so next cycle rotates to a fresh code!
            let (mut s3, _) = srv.accept().unwrap();
            let (_l, p, _b) = read_http_request(&mut s3);
            assert!(p.ends_with("/token"));
            write_http_response(&mut s3, "400 Bad Request", r#"{"error":"slow_down"}"#);

            // 4) Second devicecode request
            let (mut s4, _) = srv.accept().unwrap();
            let (_l, p, _b) = read_http_request(&mut s4);
            assert!(p.ends_with("/devicecode"));
            write_http_response(
                &mut s4,
                "200 OK",
                r#"{"device_code":"dev-2","user_code":"CODE-2","verification_uri":"https://www.microsoft.com/link","expires_in":4,"interval":1}"#,
            );

            // A truncated rate-limit response still delays the next device code request.
            let (mut s5, _) = srv.accept().unwrap();
            let (_l, p, b) = read_http_request(&mut s5);
            assert!(p.ends_with("/token"));
            assert!(b.contains("dev-2"));
            let rate_limit_sent = Instant::now();
            write!(
                s5,
                "HTTP/1.1 429 Too Many Requests\r\nRetry-After: 7\r\nContent-Length: 32\r\nConnection: close\r\n\r\n{{"
            )
            .unwrap();
            s5.flush().unwrap();
            drop(s5);

            let (mut s6, _) = srv.accept().unwrap();
            assert!(rate_limit_sent.elapsed() >= Duration::from_secs(7));
            let (_, path, _) = read_http_request(&mut s6);
            assert!(path.ends_with("/devicecode"));
            write_http_response(
                &mut s6,
                "200 OK",
                r#"{"device_code":"dev-3","user_code":"CODE-3","verification_uri":"https://www.microsoft.com/link","expires_in":60,"interval":1}"#,
            );

            let (mut s7, _) = srv.accept().unwrap();
            let (_, path, body) = read_http_request(&mut s7);
            assert!(path.ends_with("/token"));
            assert!(body.contains("dev-3"));
            write_http_response(
                &mut s7,
                "200 OK",
                r#"{"access_token":"dc-access","refresh_token":"dc-refresh","expires_in":3600}"#,
            );
        });

        let client = direct_test_client(Duration::from_secs(3));
        let cancel = AtomicBool::new(false);
        let mut codes = Vec::new();
        let token = acquire_msa_token_device_code(
            &client,
            "c36a9fb6-4f2a-41ff-90bd-ae7cc92031eb",
            &cancel,
            &mut |ev| {
                if let MsaProgress::DeviceCodeReady { user_code, .. } = ev {
                    codes.push(user_code);
                }
            },
        )
        .unwrap();
        srv_handle.join().unwrap();
        assert_eq!(codes, ["CODE-1", "CODE-2", "CODE-3"]);
        assert_eq!(token.token, "dc-access");
        assert_eq!(token.refresh_token, "dc-refresh");
    }

    #[test]
    fn silent_refresh_checks_client_id_empty_token_and_hard_failure() {
        let srv = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = srv.local_addr().unwrap();
        let _tok_url = EnvVarGuard::set("PRISM_MSA_TOKEN_URL", &format!("http://{addr}/token"));
        let client = direct_test_client(Duration::from_secs(2));
        let cancel = AtomicBool::new(false);

        let mismatch = Account {
            msa_client_id: "old-id".into(),
            msa_token: Some(StoredToken { refresh_token: "r".into(), ..Default::default() }),
            ..Default::default()
        };
        assert_eq!(
            refresh_msa_token(&client, "new-id", &mismatch, &cancel).unwrap_err().kind,
            MsaFailureKind::Disabled
        );

        let empty_ref = Account {
            msa_client_id: "same-id".into(),
            msa_token: Some(StoredToken { refresh_token: "".into(), ..Default::default() }),
            ..Default::default()
        };
        assert_eq!(
            refresh_msa_token(&client, "same-id", &empty_ref, &cancel).unwrap_err().kind,
            MsaFailureKind::Disabled
        );

        let h = std::thread::spawn(move || {
            let (mut s, _) = srv.accept().unwrap();
            let _ = read_http_request(&mut s);
            write_http_response(
                &mut s,
                "400 Bad Request",
                r#"{"error":"invalid_grant","error_description":"revoked"}"#,
            );
        });
        let valid = Account {
            msa_client_id: "same-id".into(),
            msa_token: Some(StoredToken { refresh_token: "revoked-ref".into(), ..Default::default() }),
            ..Default::default()
        };
        let err = refresh_msa_token(&client, "same-id", &valid, &cancel).unwrap_err();
        h.join().unwrap();
        assert_eq!(err.kind, MsaFailureKind::FailedHard);
    }

    #[test]
    fn full_auth_pipeline_populates_tokens_entitlements_profile_and_skin_cache() {
        use image::{ImageFormat, Rgba, RgbaImage};

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let mut skin_png = Vec::new();
        RgbaImage::from_pixel(64, 64, Rgba([20, 120, 220, 255]))
            .write_to(&mut std::io::Cursor::new(&mut skin_png), ImageFormat::Png)
            .unwrap();

        let srv = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = srv.local_addr().unwrap();
        let dc_url = format!("http://{addr}/devicecode");
        let tok_url = format!("http://{addr}/token");
        let xbl_url = format!("http://{addr}/xbox");
        let xsts_url = format!("http://{addr}/xsts");
        let mc_login_url = format!("http://{addr}/launcher/login");
        let ent_url = format!("http://{addr}/entitlements/license");
        let prof_url = format!("http://{addr}/minecraft/profile");
        let skin_url = format!("http://{addr}/texture/hero.png");
        let skin_url_clone = skin_url;

        let _env = EnvVarGuard::set_many(&[
            ("PRISM_MSA_DEVICECODE_URL", Some(dc_url.as_str())),
            ("PRISM_MSA_TOKEN_URL", Some(tok_url.as_str())),
            ("PRISM_XBOX_USER_AUTH_URL", Some(xbl_url.as_str())),
            ("PRISM_XBOX_XSTS_AUTH_URL", Some(xsts_url.as_str())),
            ("PRISM_MC_LAUNCHER_LOGIN_URL", Some(mc_login_url.as_str())),
            ("PRISM_MC_ENTITLEMENTS_URL", Some(ent_url.as_str())),
            ("PRISM_MC_PROFILE_URL", Some(prof_url.as_str())),
        ]);

        let srv_handle = std::thread::spawn(move || {
            for step in 0..7 {
                let (mut s, _) = srv.accept().unwrap();
                let (_l, path, body) = read_http_request(&mut s);
                match step {
                    0 => {
                        assert!(path.starts_with("/devicecode"));
                        write_http_response(
                            &mut s,
                            "200 OK",
                            r#"{"device_code":"dc","user_code":"ABCD-EFGH","verification_uri":"https://www.microsoft.com/link","expires_in":120,"interval":1}"#,
                        );
                    }
                    1 => {
                        assert!(path.starts_with("/token"));
                        write_http_response(
                            &mut s,
                            "200 OK",
                            r#"{"access_token":"msa-tok","refresh_token":"msa-ref","expires_in":3600}"#,
                        );
                    }
                    2 => {
                        assert!(path.starts_with("/xbox"));
                        assert!(body.contains("d=msa-tok"));
                        write_http_response(
                            &mut s,
                            "200 OK",
                            r#"{"IssueInstant":"2026-12-04T00:00:00Z","NotAfter":"2026-12-05T00:00:00Z","Token":"xbl-tok","DisplayClaims":{"xui":[{"uhs":"uhs-123"}]}}"#,
                        );
                    }
                    3 => {
                        assert!(path.starts_with("/xsts"));
                        assert!(body.contains("xbl-tok"));
                        write_http_response(
                            &mut s,
                            "200 OK",
                            r#"{"IssueInstant":"2026-12-04T00:00:00Z","NotAfter":"2026-12-05T00:00:00Z","Token":"xsts-tok","DisplayClaims":{"xui":[{"uhs":"uhs-123"}]}}"#,
                        );
                    }
                    4 => {
                        assert!(path.starts_with("/launcher/login"));
                        assert!(body.contains("XBL3.0 x=uhs-123;xsts-tok"));
                        write_http_response(
                            &mut s,
                            "200 OK",
                            r#"{"username":"xbl-user-guid","access_token":"mc-access-jwt","expires_in":86400}"#,
                        );
                    }
                    5 => {
                        assert!(path.starts_with("/entitlements/license"));
                        write_http_response(
                            &mut s,
                            "200 OK",
                            r#"{"items":[{"name":"game_minecraft"},{"name":"product_minecraft"}]}"#,
                        );
                    }
                    6 => {
                        assert!(path.starts_with("/minecraft/profile"));
                        write_http_response(
                            &mut s,
                            "200 OK",
                            &serde_json::json!({
                                "id": "069a79f444e94726a5befca90e38aaf5",
                                "name": "HeroPlayer",
                                "skins": [{ "id": "sk1", "state": "ACTIVE", "url": skin_url_clone, "variant": "SLIM" }],
                                "capes": [{ "id": "cape-1", "state": "ACTIVE", "url": "http://127.0.0.1:1/cape.png", "alias": "Migrator" }]
                            })
                            .to_string(),
                        );
                    }
                    _ => unreachable!(),
                }
            }
            // Step 7: Skin PNG binary
            let (mut s, _) = srv.accept().unwrap();
            let (_l, path, _b) = read_http_request(&mut s);
            assert!(path.starts_with("/texture/hero.png"));
            let hdr = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                skin_png.len()
            );
            let _ = s.write_all(hdr.as_bytes());
            let _ = s.write_all(&skin_png);
            let _ = s.flush();
        });

        let client = direct_test_client(Duration::from_secs(3));
        let cancel = AtomicBool::new(false);
        let outcome = execute_auth_flow_with_client(
            root,
            &client,
            "c36a9fb6-4f2a-41ff-90bd-ae7cc92031eb",
            MsaFlowAction::LoginDeviceCode,
            &cancel,
            |_| {},
        );
        assert_eq!(outcome.state, AccountState::Online, "{:?}", outcome.error);
        srv_handle.join().unwrap();
        let acc = &outcome.account;
        assert_eq!(acc.account_type, AccountType::Msa);
        assert_eq!(acc.username, "HeroPlayer");
        assert_eq!(acc.uuid, "069a79f444e94726a5befca90e38aaf5");
        assert!(acc.owns_minecraft());
        assert!(acc.entitlement.can_play_minecraft);
        assert_eq!(acc.yggdrasil_token.as_ref().unwrap().token, "mc-access-jwt");
        assert_eq!(acc.capes.len(), 1);
        assert_eq!(acc.skin.as_ref().unwrap().cape_id, "cape-1");
        let cached = msa_skin_cache_path(root, acc.account_key());
        assert!(cached.is_file());
        assert!(
            fs::read_dir(root.join("skins"))
                .unwrap()
                .filter_map(|e| e.ok())
                .all(|e| e.path().extension().is_none_or(|ext| ext != "png"))
        );
    }

    #[test]
    fn xsts_error_codes_and_uhs_mismatch_map_to_expected_states() {
        let srv = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = srv.local_addr().unwrap();
        let tok_url = format!("http://{addr}/token");
        let xbl_url = format!("http://{addr}/xbox");
        let xsts_url = format!("http://{addr}/xsts");
        let _env = EnvVarGuard::set_many(&[
            ("PRISM_MSA_TOKEN_URL", Some(tok_url.as_str())),
            ("PRISM_XBOX_USER_AUTH_URL", Some(xbl_url.as_str())),
            ("PRISM_XBOX_XSTS_AUTH_URL", Some(xsts_url.as_str())),
        ]);

        let h = std::thread::spawn(move || {
            // Case 1: UHS mismatch
            for _ in 0..3 {
                let (mut s, _) = srv.accept().unwrap();
                let (_l, p, _b) = read_http_request(&mut s);
                if p == "/token" {
                    write_http_response(&mut s, "200 OK", r#"{"access_token":"m1","refresh_token":"r1","expires_in":3600}"#);
                } else if p == "/xbox" {
                    write_http_response(&mut s, "200 OK", r#"{"Token":"xt","DisplayClaims":{"xui":[{"uhs":"uhs-a"}]}}"#);
                } else {
                    write_http_response(&mut s, "200 OK", r#"{"Token":"st","DisplayClaims":{"xui":[{"uhs":"uhs-b"}]}}"#);
                }
            }
            // Case 2..4: XErr codes
            for code in [2148916233_i64, 2148916235_i64, 2148916238_i64] {
                for _ in 0..3 {
                    let (mut s, _) = srv.accept().unwrap();
                    let (_l, p, _b) = read_http_request(&mut s);
                    if p == "/token" {
                        write_http_response(&mut s, "200 OK", r#"{"access_token":"m1","refresh_token":"r1","expires_in":3600}"#);
                    } else if p == "/xbox" {
                        write_http_response(&mut s, "200 OK", r#"{"Token":"xt","DisplayClaims":{"xui":[{"uhs":"uhs-a"}]}}"#);
                    } else {
                        write_http_response(&mut s, "401 Unauthorized", &format!(r#"{{"XErr":{code}}}"#));
                    }
                }
            }
        });

        let dir = tempfile::tempdir().unwrap();
        let client = direct_test_client(Duration::from_secs(2));
        let cancel = AtomicBool::new(false);
        let base_acc = Account {
            id: "k1".into(),
            account_type: AccountType::Msa,
            msa_client_id: "cid".into(),
            msa_token: Some(StoredToken { refresh_token: "r1".into(), ..Default::default() }),
            ..Default::default()
        };

        let r_mismatch = execute_auth_flow_with_client(
            dir.path(),
            &client,
            "cid",
            MsaFlowAction::Refresh(Box::new(base_acc.clone())),
            &cancel,
            |_| {},
        );
        assert_eq!(r_mismatch.state, AccountState::Errored);
        assert!(
            r_mismatch.error.as_deref().unwrap_or_default().contains("uhs"),
            "unexpected error: {:?}",
            r_mismatch.error
        );

        let r_no_xbl = execute_auth_flow_with_client(
            dir.path(),
            &client,
            "cid",
            MsaFlowAction::Refresh(Box::new(base_acc.clone())),
            &cancel,
            |_| {},
        );
        assert_eq!(r_no_xbl.state, AccountState::Errored);
        assert!(r_no_xbl.error.unwrap().contains("Xbox Live profile"));

        let r_country = execute_auth_flow_with_client(
            dir.path(),
            &client,
            "cid",
            MsaFlowAction::Refresh(Box::new(base_acc.clone())),
            &cancel,
            |_| {},
        );
        assert!(r_country.error.unwrap().contains("not available in your country"));

        let r_family = execute_auth_flow_with_client(
            dir.path(),
            &client,
            "cid",
            MsaFlowAction::Refresh(Box::new(base_acc)),
            &cancel,
            |_| {},
        );
        assert!(r_family.error.unwrap().contains("underaged"));
        h.join().unwrap();
    }

    #[test]
    fn refresh_distinguishes_authentication_outage_from_transport_failure() {
        for server_available in [true, false] {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let url = format!("http://{}/token", listener.local_addr().unwrap());
            let _endpoint = EnvVarGuard::set("PRISM_MSA_TOKEN_URL", &url);
            let server = if server_available {
                Some(std::thread::spawn(move || {
                    let (mut connection, _) = listener.accept().unwrap();
                    let (_, path, _) = read_http_request(&mut connection);
                    assert_eq!(path, "/token");
                    write_http_response(&mut connection, "503 Service Unavailable", "temporary outage");
                }))
            } else {
                drop(listener);
                None
            };
            let dir = tempfile::tempdir().unwrap();
            let outcome = execute_auth_flow_with_client(
                dir.path(),
                &direct_test_client(Duration::from_secs(2)),
                "fixture-client",
                MsaFlowAction::Refresh(Box::new(Account {
                    account_type: AccountType::Msa,
                    msa_client_id: "fixture-client".into(),
                    msa_token: Some(StoredToken { refresh_token: "fixture-refresh".into(), ..Default::default() }),
                    ..Default::default()
                })),
                &AtomicBool::new(false),
                |_| {},
            );
            if let Some(server) = server {
                server.join().unwrap();
            }
            assert_eq!(outcome.state, AccountState::Offline);
            assert!(outcome.network_error);
            assert_eq!(outcome.server_unavailable, server_available);
        }
    }

    #[test]
    fn transient_entitlement_failure_preserves_cached_ownership_and_404_profile_stays_online() {
        let srv = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = srv.local_addr().unwrap();
        let tok_url = format!("http://{addr}/token");
        let xbl_url = format!("http://{addr}/xbox");
        let xsts_url = format!("http://{addr}/xsts");
        let mc_login_url = format!("http://{addr}/launcher/login");
        let ent_url = format!("http://{addr}/entitlements/license");
        let prof_url = format!("http://{addr}/minecraft/profile");
        let _env = EnvVarGuard::set_many(&[
            ("PRISM_MSA_TOKEN_URL", Some(tok_url.as_str())),
            ("PRISM_XBOX_USER_AUTH_URL", Some(xbl_url.as_str())),
            ("PRISM_XBOX_XSTS_AUTH_URL", Some(xsts_url.as_str())),
            ("PRISM_MC_LAUNCHER_LOGIN_URL", Some(mc_login_url.as_str())),
            ("PRISM_MC_ENTITLEMENTS_URL", Some(ent_url.as_str())),
            ("PRISM_MC_PROFILE_URL", Some(prof_url.as_str())),
        ]);

        let h = std::thread::spawn(move || {
            for _ in 0..5 {
                let (mut s, _) = srv.accept().unwrap();
                let (_l, p, _b) = read_http_request(&mut s);
                if p == "/token" {
                    write_http_response(&mut s, "200 OK", r#"{"access_token":"m1","refresh_token":"r1","expires_in":3600}"#);
                } else if p == "/xbox" {
                    write_http_response(&mut s, "200 OK", r#"{"Token":"xt","DisplayClaims":{"xui":[{"uhs":"uhs-a"}]}}"#);
                } else if p == "/xsts" {
                    write_http_response(&mut s, "200 OK", r#"{"Token":"st","DisplayClaims":{"xui":[{"uhs":"uhs-a"}]}}"#);
                } else if p == "/launcher/login" {
                    write_http_response(&mut s, "200 OK", r#"{"access_token":"mc-new","expires_in":86400}"#);
                } else if p.starts_with("/entitlements") {
                    write_http_response(&mut s, "503 Service Unavailable", "temporary outage");
                }
            }
            let (mut s, _) = srv.accept().unwrap();
            let (_l, p, _b) = read_http_request(&mut s);
            assert!(p == "/minecraft/profile");
            write_http_response(&mut s, "404 Not Found", r#"{"error":"NOT_FOUND"}"#);
        });

        let dir = tempfile::tempdir().unwrap();
        let client = direct_test_client(Duration::from_secs(2));
        let cancel = AtomicBool::new(false);
        let cached = Account {
            id: "k2".into(),
            account_type: AccountType::Msa,
            username: "OldName".into(),
            uuid: "old-uuid".into(),
            msa_client_id: "cid".into(),
            msa_token: Some(StoredToken { refresh_token: "r1".into(), ..Default::default() }),
            entitlement: MinecraftEntitlement {
                owns_minecraft: true,
                can_play_minecraft: true,
                validity: Validity::Assumed,
            },
            ..Default::default()
        };
        let outcome = execute_auth_flow_with_client(
            dir.path(),
            &client,
            "cid",
            MsaFlowAction::Refresh(Box::new(cached)),
            &cancel,
            |_| {},
        );
        assert_eq!(outcome.state, AccountState::Online);
        h.join().unwrap();
        assert!(outcome.account.owns_minecraft());
        assert_eq!(outcome.account.entitlement.validity, Validity::Assumed);
        assert!(!outcome.account.has_profile());
    }

    #[test]
    fn execute_msa_skin_sync_with_progress_updates_stages_and_aborts_cleanly() {
        use image::{ImageFormat, Rgba, RgbaImage};
        use std::sync::atomic::AtomicUsize;

        let mut skin_png = Vec::new();
        RgbaImage::from_pixel(64, 64, Rgba([40, 160, 220, 255]))
            .write_to(&mut std::io::Cursor::new(&mut skin_png), ImageFormat::Png)
            .unwrap();

        let srv = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = srv.local_addr().unwrap();
        let prof_url = format!("http://{addr}/minecraft/profile");
        let _env = EnvVarGuard::set("PRISM_MC_PROFILE_URL", &prof_url);

        let post_hits = Arc::new(AtomicUsize::new(0));
        let cape_hits = Arc::new(AtomicUsize::new(0));
        let prof_hits = Arc::new(AtomicUsize::new(0));
        let post_s = Arc::clone(&post_hits);
        let cape_s = Arc::clone(&cape_hits);
        let prof_s = Arc::clone(&prof_hits);

        let progress = crate::system::progress::TaskProgress::noop();
        let progress_srv = Arc::clone(&progress);
        let srv_handle = std::thread::spawn(move || {
            let (mut s, _) = srv.accept().unwrap();
            let (line, _p, _b) = read_http_request(&mut s);
            assert!(line.starts_with("POST /minecraft/profile/skins"));
            post_s.fetch_add(1, Ordering::Relaxed);
            // Trigger abort right after skin upload succeeds so cape & profile are skipped.
            progress_srv.abort();
            write_http_response(&mut s, "200 OK", "{}");

            srv.set_nonblocking(true).unwrap();
            if let Ok((mut extra, _)) = srv.accept() {
                let (line, _, _) = read_http_request(&mut extra);
                if line.contains("/capes/") {
                    cape_s.fetch_add(1, Ordering::Relaxed);
                } else {
                    prof_s.fetch_add(1, Ordering::Relaxed);
                }
            }
        });

        let dir = tempfile::tempdir().unwrap();
        let msa = Account {
            id: "msa-sync-abort".into(),
            account_type: AccountType::Msa,
            uuid: "0123456789abcdef0123456789abcdef".into(),
            username: "SyncHero".into(),
            validity: Validity::Certain,
            yggdrasil_token: Some(StoredToken {
                token: "mc-tok".into(),
                not_after: i64::MAX / 2,
                ..Default::default()
            }),
            ..Default::default()
        };
        crate::system::auth::upsert_msa(dir.path(), msa).unwrap();

        let client = direct_test_client(Duration::from_secs(3));
        let http_cfg = HttpConfig {
            proxy_mode: crate::system::http::ProxyMode::None,
            ..Default::default()
        };
        let cancel = AtomicBool::new(false);
        let err = execute_msa_skin_sync_with_client_and_progress(
            dir.path(),
            Some(&client),
            &http_cfg,
            None,
            "msa-sync-abort",
            MsaSkinSyncOp::Upload {
                png_bytes: Some(skin_png.clone()),
                model: crate::skins::model::SkinArmModel::Classic,
                cape_id: Some("cape-1".into()),
            },
            &cancel,
            Some(&progress),
        )
        .unwrap_err();
        srv_handle.join().unwrap();

        assert!(!err.hard_failure);
        assert!(!err.network_error);
        assert!(err.message.to_ascii_lowercase().contains("cancel"), "got {:?}", err);
        assert_eq!(post_hits.load(Ordering::Relaxed), 1);
        assert_eq!(cape_hits.load(Ordering::Relaxed), 0);
        assert_eq!(prof_hits.load(Ordering::Relaxed), 0);
        assert_eq!(progress.snapshot().status, "Uploading skin...");
        drop(_env);

        // Happy path records expected stage statuses through completion (Upload + Cape + Profile, then Reset).
        let srv2 = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr2 = srv2.local_addr().unwrap();
        let prof_url2 = format!("http://{addr2}/minecraft/profile");
        let _env2 = EnvVarGuard::set("PRISM_MC_PROFILE_URL", &prof_url2);
        let stages = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let stages_s = Arc::clone(&stages);
        let prog2 = crate::system::progress::TaskProgress::noop();
        let p2_srv = Arc::clone(&prog2);
        let skin_url2 = format!("http://{addr2}/skin.png");
        let skin_png_srv = skin_png.clone();
        let srv2_handle = std::thread::spawn(move || {
            let mut deleted = false;
            for step in 0..6 {
                let (mut s, _) = srv2.accept().unwrap();
                let (line, _, _) = read_http_request(&mut s);
                stages_s.lock().unwrap().push(p2_srv.snapshot().status);
                if line.starts_with("POST /minecraft/profile/skins")
                    || line.starts_with("PUT /minecraft/profile/capes/active")
                {
                    write_http_response(&mut s, "200 OK", "{}");
                } else if line.starts_with("DELETE /minecraft/profile/skins/active") {
                    deleted = true;
                    write_http_response(&mut s, "200 OK", "{}");
                } else if line.starts_with("GET /minecraft/profile ") {
                    let skins = if deleted {
                        serde_json::json!([])
                    } else {
                        serde_json::json!([{ "id": "s1", "state": "ACTIVE", "url": skin_url2, "variant": "CLASSIC" }])
                    };
                    let body = serde_json::json!({
                        "id": "0123456789abcdef0123456789abcdef",
                        "name": "SyncHero",
                        "skins": skins,
                        "capes": []
                    })
                    .to_string();
                    write_http_response(&mut s, "200 OK", &body);
                } else if line.starts_with("GET /skin.png ") {
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        skin_png_srv.len()
                    );
                    let _ = s.write_all(hdr.as_bytes());
                    let _ = s.write_all(&skin_png_srv);
                    let _ = s.flush();
                } else {
                    panic!("Unexpected request {step}: {line}");
                }
            }
        });

        let synced = execute_msa_skin_sync_with_client_and_progress(
            dir.path(),
            Some(&client),
            &http_cfg,
            None,
            "msa-sync-abort",
            MsaSkinSyncOp::Upload {
                png_bytes: Some(skin_png),
                model: crate::skins::model::SkinArmModel::Classic,
                cape_id: Some("cape-1".into()),
            },
            &cancel,
            Some(&prog2),
        )
        .unwrap();
        assert_eq!(synced.username, "SyncHero");

        // Also test Reset stage status.
        let reset = execute_msa_skin_sync_with_client_and_progress(
            dir.path(),
            Some(&client),
            &http_cfg,
            None,
            "msa-sync-abort",
            MsaSkinSyncOp::Reset,
            &cancel,
            Some(&prog2),
        )
        .unwrap();
        assert!(reset.skin.as_ref().unwrap().path.is_none());
        srv2_handle.join().unwrap();

        let observed = stages.lock().unwrap().clone();
        assert!(observed.contains(&"Uploading skin...".to_owned()), "stages: {observed:?}");
        assert!(observed.contains(&"Changing active cape...".to_owned()), "stages: {observed:?}");
        assert!(observed.contains(&"Deleting active skin...".to_owned()), "stages: {observed:?}");
        assert!(observed.contains(&"Refreshing Minecraft profile...".to_owned()), "stages: {observed:?}");
        assert_eq!(prog2.snapshot().status, "Refreshing Minecraft profile...");
    }

    #[test]
    fn cape_retry_refreshes_the_token_without_reuploading_the_skin() -> anyhow::Result<()> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let base = format!("http://{}", listener.local_addr()?);
        let endpoints = [
            ("PRISM_MSA_TOKEN_URL", format!("{base}/token")),
            ("PRISM_XBOX_USER_AUTH_URL", format!("{base}/xbox")),
            ("PRISM_XBOX_XSTS_AUTH_URL", format!("{base}/xsts")),
            ("PRISM_MC_LAUNCHER_LOGIN_URL", format!("{base}/launcher/login")),
            ("PRISM_MC_ENTITLEMENTS_URL", format!("{base}/entitlements/license")),
            ("PRISM_MC_PROFILE_URL", format!("{base}/minecraft/profile")),
        ];
        let variables = endpoints.iter().map(|(key, url)| (*key, Some(url.as_str()))).collect::<Vec<_>>();
        let _environment = EnvVarGuard::set_many(&variables);
        const UUID: &str = "0123456789abcdef0123456789abcdef";
        const PROFILE: &str = r#"{"id":"0123456789abcdef0123456789abcdef","name":"Fixture","skins":[],"capes":[]}"#;
        let server = std::thread::spawn(move || {
            for (expected, status, body) in [
                ("POST /minecraft/profile/skins", "200 OK", "{}"),
                ("PUT /minecraft/profile/capes/active", "401 Unauthorized", "{}"),
                ("POST /token", "200 OK", r#"{"access_token":"new-ms","refresh_token":"new-refresh","expires_in":3600}"#),
                ("POST /xbox", "200 OK", r#"{"Token":"user-token","DisplayClaims":{"xui":[{"uhs":"fixture"}]}}"#),
                ("POST /xsts", "200 OK", r#"{"Token":"xsts-token","DisplayClaims":{"xui":[{"uhs":"fixture"}]}}"#),
                ("POST /launcher/login", "200 OK", r#"{"access_token":"new-mc","expires_in":86400}"#),
                ("GET /entitlements/license", "200 OK", r#"{"items":[{"name":"game_minecraft"}]}"#),
                ("GET /minecraft/profile ", "200 OK", PROFILE),
                ("PUT /minecraft/profile/capes/active", "200 OK", "{}"),
                ("GET /minecraft/profile ", "200 OK", PROFILE),
            ] {
                let (mut socket, _) = listener.accept().unwrap();
                let (request, _, _) = read_http_request(&mut socket);
                assert!(request.starts_with(expected), "Expected {expected}, got {request}");
                write_http_response(&mut socket, status, body);
            }
        });
        let root = tempfile::tempdir()?;
        crate::system::auth::upsert_msa(root.path(), Account {
            id: "skin-retry-fixture".into(), uuid: UUID.into(), username: "Fixture".into(),
            account_type: AccountType::Msa, msa_client_id: "fixture-client".into(),
            msa_token: Some(StoredToken { refresh_token: "old-refresh".into(), ..Default::default() }),
            yggdrasil_token: Some(StoredToken { token: "old-mc".into(), not_after: i64::MAX / 2, ..Default::default() }),
            ..Default::default()
        })?;
        let mut png = std::io::Cursor::new(Vec::new());
        image::RgbaImage::new(64, 64).write_to(&mut png, image::ImageFormat::Png)?;
        let account = execute_msa_skin_sync_with_client_and_progress(
            root.path(), Some(&direct_test_client(Duration::from_secs(3))), &HttpConfig::default(),
            Some("fixture-client"), "skin-retry-fixture", MsaSkinSyncOp::Upload {
                png_bytes: Some(png.into_inner()), model: crate::skins::model::SkinArmModel::Classic,
                cape_id: Some("fixture-cape".into()),
            }, &AtomicBool::new(false), None,
        ).map_err(|error| anyhow::anyhow!(error.message))?;
        server.join().expect("skin and cape request sequence");
        assert_eq!(account.yggdrasil_token.unwrap().token, "new-mc");
        Ok(())
    }

    #[test]
    fn refresh_omits_refresh_token_xui_array_400_xerr_stray_loopback_and_sync_saves_tokens() {
        let srv = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = srv.local_addr().unwrap();
        let dc_url = format!("http://{addr}/devicecode");
        let tok_url = format!("http://{addr}/token");
        let xbl_url = format!("http://{addr}/xbox");
        let xsts_url = format!("http://{addr}/xsts");
        let mc_login_url = format!("http://{addr}/launcher/login");
        let ent_url = format!("http://{addr}/entitlements/license");
        let prof_url = format!("http://{addr}/minecraft/profile");
        let _env = EnvVarGuard::set_many(&[
            ("PRISM_MSA_DEVICECODE_URL", Some(dc_url.as_str())),
            ("PRISM_MSA_TOKEN_URL", Some(tok_url.as_str())),
            ("PRISM_XBOX_USER_AUTH_URL", Some(xbl_url.as_str())),
            ("PRISM_XBOX_XSTS_AUTH_URL", Some(xsts_url.as_str())),
            ("PRISM_MC_LAUNCHER_LOGIN_URL", Some(mc_login_url.as_str())),
            ("PRISM_MC_ENTITLEMENTS_URL", Some(ent_url.as_str())),
            ("PRISM_MC_PROFILE_URL", Some(prof_url.as_str())),
            ("PRISM_MSA_AUTHORIZE_URL", Some("http://127.0.0.1:1/oauth2/v2.0/authorize")),
            ("PRISM_MSA_LOGIN_CALLBACK_URL", Some("https://example.invalid/ok")),
        ]);
        let client = direct_test_client(Duration::from_secs(3));
        let cancel = AtomicBool::new(false);

        // 1) Refresh omitting refresh_token preserves previous refresh_token.
        let h1 = std::thread::spawn(move || {
            let (mut s, _) = srv.accept().unwrap();
            let _ = read_http_request(&mut s);
            write_http_response(&mut s, "200 OK", r#"{"access_token":"new-acc","expires_in":3600}"#);
            srv
        });
        let acct = Account {
            msa_client_id: "cid".into(),
            msa_token: Some(StoredToken {
                refresh_token: "keep-ref".into(),
                ..Default::default()
            }),
            ..Default::default()
        };
        let refreshed = refresh_msa_token(&client, "cid", &acct, &cancel).unwrap();
        assert_eq!(refreshed.token, "new-acc");
        assert_eq!(refreshed.refresh_token, "keep-ref");
        let srv = h1.join().unwrap();

        // 2) parse_x_token finds uhs in non-first DisplayClaims.xui entry; xbox_xsts_auth maps 400 XErr.
        let parsed_x = parse_x_token(
            br#"{"Token":"xtok","DisplayClaims":{"xui":[{"gtg":"Player"},{"uhs":"uhs-second"}]}}"#,
        )
        .unwrap();
        assert_eq!(parsed_x.extra.get("uhs").map(String::as_str), Some("uhs-second"));

        let h2 = std::thread::spawn(move || {
            let (mut s, _) = srv.accept().unwrap();
            let _ = read_http_request(&mut s);
            write_http_response(&mut s, "400 Bad Request", r#"{"XErr":2148916233}"#);
            srv
        });
        let err_x = xbox_xsts_auth(&client, &parsed_x, &cancel).unwrap_err();
        assert!(err_x.message.contains("Xbox Live profile"), "got {}", err_x.message);
        let srv = h2.join().unwrap();

        // 3) Stray bare `GET / HTTP/1.1` does NOT abort loopback listener; valid callback succeeds afterward.
        let (url_tx, url_rx) = mpsc::channel();
        let cli_b = client.clone();
        let cancel_b = Arc::new(AtomicBool::new(false));
        let cancel_b2 = Arc::clone(&cancel_b);
        let worker_b = std::thread::spawn(move || {
            acquire_msa_token_browser(&cli_b, "cid", &cancel_b2, &mut |ev| {
                if let MsaProgress::BrowserUrlReady(u) = ev {
                    let _ = url_tx.send(u);
                }
            })
        });
        let auth_u = reqwest::Url::parse(&url_rx.recv_timeout(Duration::from_secs(3)).unwrap()).unwrap();
        let auth_q: BTreeMap<String, String> = auth_u.query_pairs().into_owned().collect();
        let redir = auth_q.get("redirect_uri").unwrap();
        let state = auth_q.get("state").unwrap();

        let h3 = std::thread::spawn(move || {
            let (mut s, _) = srv.accept().unwrap();
            let _ = read_http_request(&mut s);
            write_http_response(&mut s, "200 OK", r#"{"access_token":"b-acc","refresh_token":"b-ref","expires_in":3600}"#);
            srv
        });
        let stray_resp = client.get(format!("{redir}/")).send().unwrap();
        assert_eq!(stray_resp.status(), 400);
        let good_resp = direct_test_client_builder(Duration::from_secs(2))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap()
            .get(format!("{redir}/?code=abc&state={state}"))
            .send()
            .unwrap();
        assert_eq!(good_resp.status(), 200);
        let b_tok = worker_b.join().unwrap().unwrap();
        assert_eq!(b_tok.token, "b-acc");
        let srv = h3.join().unwrap();

        // 4) Skin sync failing AFTER proactive refresh persists rotated refresh_token anyway.
        let h4 = std::thread::spawn(move || {
            for expected in ["/token", "/xbox", "/xsts", "/launcher/login", "/entitlements/license", "/minecraft/profile"] {
                let (mut s, _) = srv.accept().unwrap();
                let (_l, p, _) = read_http_request(&mut s);
                if p.starts_with("/token") {
                    write_http_response(&mut s, "200 OK", r#"{"access_token":"m2","refresh_token":"rotated-ref","expires_in":3600}"#);
                } else if p.starts_with("/xbox") {
                    write_http_response(&mut s, "200 OK", r#"{"Token":"xt","DisplayClaims":{"xui":[{"uhs":"uhs-1"}]}}"#);
                } else if p.starts_with("/xsts") {
                    write_http_response(&mut s, "200 OK", r#"{"Token":"st","DisplayClaims":{"xui":[{"uhs":"uhs-1"}]}}"#);
                } else if p.starts_with("/launcher/login") {
                    write_http_response(&mut s, "200 OK", r#"{"access_token":"mc-new","expires_in":86400}"#);
                } else if p.starts_with("/entitlements") {
                    write_http_response(&mut s, "200 OK", r#"{"items":[{"name":"product_minecraft"}]}"#);
                } else {
                    assert!(p.starts_with(expected), "unexpected {p}");
                    write_http_response(&mut s, "404 Not Found", r#"{"error":"NOT_FOUND"}"#);
                }
            }
            let (mut s_del, _) = srv.accept().unwrap();
            let _ = read_http_request(&mut s_del);
            write_http_response(&mut s_del, "500 Internal Server Error", "{}");
            srv
        });
        let sync_dir = tempfile::tempdir().unwrap();
        let sync_acc = Account {
            id: "sync-rot".into(),
            account_type: AccountType::Msa,
            uuid: "0123456789abcdef0123456789abcdef".into(),
            username: "SyncRot".into(),
            msa_client_id: "cid".into(),
            msa_token: Some(StoredToken { refresh_token: "initial-ref".into(), ..Default::default() }),
            yggdrasil_token: Some(StoredToken { token: "".into(), not_after: 1, ..Default::default() }),
            ..Default::default()
        };
        crate::system::auth::upsert_msa(sync_dir.path(), sync_acc).unwrap();
        let http_cfg = HttpConfig { proxy_mode: crate::system::http::ProxyMode::None, ..Default::default() };
        let err = execute_msa_skin_sync_with_client_and_progress(
            sync_dir.path(),
            Some(&client),
            &http_cfg,
            Some("cid"),
            "sync-rot",
            MsaSkinSyncOp::Reset,
            &cancel,
            None,
        )
        .unwrap_err();
        assert!(!err.hard_failure);
        let srv = h4.join().unwrap();
        let persisted = crate::system::auth::accounts(sync_dir.path()).unwrap();
        assert_eq!(
            persisted[0].msa_token.as_ref().map(|t| t.refresh_token.as_str()),
            Some("rotated-ref")
        );

        // 5) Device code rotates on `expired_token` and tolerates transient HTTP 429 during polling.
        let h5 = std::thread::spawn(move || {
            let (mut s1, _) = srv.accept().unwrap();
            let _ = read_http_request(&mut s1);
            write_http_response(&mut s1, "200 OK", r#"{"device_code":"dc1","user_code":"C1","verification_uri":"https://www.microsoft.com/link","expires_in":120,"interval":1}"#);
            let (mut s2, _) = srv.accept().unwrap();
            let _ = read_http_request(&mut s2);
            let hdr429 = "HTTP/1.1 429 Too Many Requests\r\nRetry-After: 1\r\nContent-Type: text/plain\r\nContent-Length: 12\r\nConnection: close\r\n\r\nrate limited";
            let _ = s2.write_all(hdr429.as_bytes());
            let _ = s2.flush();
            let (mut s3, _) = srv.accept().unwrap();
            let _ = read_http_request(&mut s3);
            write_http_response(&mut s3, "400 Bad Request", r#"{"error":"expired_token"}"#);
            let (mut s4, _) = srv.accept().unwrap();
            let _ = read_http_request(&mut s4);
            write_http_response(&mut s4, "200 OK", r#"{"device_code":"dc2","user_code":"C2","verification_uri":"https://www.microsoft.com/link","expires_in":120,"interval":1}"#);
            let (mut s5, _) = srv.accept().unwrap();
            let _ = read_http_request(&mut s5);
            write_http_response(&mut s5, "200 OK", r#"{"access_token":"dc-tok","refresh_token":"dc-ref","expires_in":3600}"#);
        });
        let dc_tok = acquire_msa_token_device_code(&client, "cid", &cancel, &mut |_| {}).unwrap();
        h5.join().unwrap();
        assert_eq!(dc_tok.token, "dc-tok");
    }
}
