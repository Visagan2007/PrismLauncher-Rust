use anyhow::{Context, Result, bail};
use regex::Regex;
use serde::Deserialize;
use std::sync::LazyLock;

pub const MCLOGS_API: &str = "https://api.mclo.gs/1/log";

static WIN_PATH_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)[a-z]:\\users\\[^\s\\/]+").unwrap());
static UNIX_PATH_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"/(?:home|Users)/[^\s\\/]+").unwrap());
static TOKEN_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(--accessToken\s+|accessToken=|\btoken[:=\s]\s*)[a-zA-Z0-9_\-\.]{8,}").unwrap()
});
static SESSION_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(session:[a-f0-9\-]{36})").unwrap());

#[derive(Debug, Deserialize)]
pub struct McLogsResponse {
    pub success: bool,
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub raw: Option<String>,
    #[serde(default)]
    pub error: Option<String>,
}

/// Anonymizes log content by stripping user paths and sensitive tokens
pub fn anonymize_log(log: &str) -> String {
    // 1. Replace Windows user directory paths: C:\Users\<Username>\ -> C:\Users\<redacted>\
    let res = WIN_PATH_RE.replace_all(log, "C:\\Users\\<user>");

    // 2. Replace Unix home paths: /home/<user>/ -> /home/<user>/
    let res = UNIX_PATH_RE.replace_all(&res, "/home/<user>");

    // 3. Mask access tokens or session ids
    let res = TOKEN_RE.replace_all(&res, "$1<redacted>");

    // 4. Mask UUIDs in session contexts
    let res = SESSION_RE.replace_all(&res, "session:<redacted>");

    res.into_owned()
}

/// Uploads log text to mclo.gs, returning the shareable URL
pub fn upload_log(log_text: &str) -> Result<String> {
    if log_text.trim().is_empty() {
        bail!("Cannot upload an empty log.");
    }

    let sanitized = anonymize_log(log_text);

    let client = reqwest::blocking::Client::builder()
        .user_agent(crate::build_config::user_agent())
        .timeout(std::time::Duration::from_secs(15))
        .build()
        .unwrap_or_default();

    let api_url = crate::build_config::endpoints::mclogs_api();
    let resp = client
        .post(&api_url)
        .form(&[("content", &sanitized)])
        .send()
        .context("Failed to send log to mclo.gs API")?;

    if !resp.status().is_success() {
        bail!("mclo.gs API returned HTTP status {}", resp.status());
    }

    let result: McLogsResponse = resp.json().context("Failed to parse mclo.gs JSON response")?;

    if !result.success {
        let err = result.error.unwrap_or_else(|| "Unknown error".into());
        bail!("mclo.gs upload rejected: {err}");
    }

    result.url.context("mclo.gs response did not include a URL")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn anonymizes_sensitive_paths_and_tokens() {
        let raw = "Loading from C:\\Users\\Visagan\\AppData\\Roaming\\PrismLauncher\nStarting Minecraft with --accessToken eyJhbGciOiJIUzI1NiJ9.somerandomtokenhere\n";
        let clean = anonymize_log(raw);
        assert!(!clean.contains("Visagan"));
        assert!(!clean.contains("somerandomtokenhere"));
        assert!(clean.contains("<user>"));
        assert!(clean.contains("<redacted>"));
    }
}

