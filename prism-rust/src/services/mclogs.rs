use anyhow::{Context, Result, bail, ensure};
use regex::Regex;
use reqwest::Url;
use serde::Deserialize;
use std::sync::LazyLock;

pub const MCLOGS_API: &str = "https://api.mclo.gs/1/log";
const MCLOGS_RESPONSE_LIMIT: u64 = 1024 * 1024;

static WIN_PATH_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)([a-z]:)([\\/])users([\\/])(?:[^\s\\/:<>|?*"]+(?: [^\s\\/:<>|?*"]+)*([\\/])|[^\s\\/:<>|?*"]+)"#).unwrap()
});
static UNIX_PATH_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(^|[^a-zA-Z0-9_])(/(?:home|[Uu]sers)/)(?:[^\s/:"']+(?: [^\s/:"']+)*(/)|[^\s/:"']+)"#).unwrap()
});
static TOKEN_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)(--accessToken(?:\s+|=)|"?(?:access_?token|refresh_?token)"?\s*[:=]\s*|\btoken(?:"?\s*[:=]\s*|\s+)|\bBearer\s+)(["']?)[a-zA-Z0-9_\-\.+/=]{8,}"#).unwrap()
});
static SESSION_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\bsession:(?:[a-f0-9]{32}|[a-f0-9\-]{36})").unwrap()
});
static SESSION_ID_LOG_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\(Session ID is [^)\r\n]+\)").unwrap());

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
    // 1. Replace Windows user directory paths: C:\Users\<Username>\ or C:/Users/<Username>/
    let res = WIN_PATH_RE.replace_all(log, "${1}${2}Users${3}<user>${4}");

    // 2. Replace Unix home paths while preserving /home/ vs /Users/
    let res = UNIX_PATH_RE.replace_all(&res, "${1}${2}<user>${3}");

    // 3. Mask access tokens, bearer tokens, and refresh tokens
    let res = TOKEN_RE.replace_all(&res, "${1}${2}<redacted>");

    // 4. Mask UUIDs and Minecraft session ID lines
    let res = SESSION_RE.replace_all(&res, "session:<redacted>");
    let res = SESSION_ID_LOG_RE.replace_all(&res, "(Session ID is <redacted>)");

    res.into_owned()
}

/// Uploads log text to mclo.gs, returning the shareable URL
pub fn upload_log(log_text: &str) -> Result<String> {
    if log_text.trim().is_empty() {
        bail!("Cannot upload an empty log.");
    }

    let api_url = crate::build_config::endpoints::mclogs_api();
    let parsed = Url::parse(&api_url).context("Invalid mclo.gs API URL")?;
    validate_mclogs_url(&parsed)?;

    let sanitized = anonymize_log(log_text);
    let client = crate::system::http::api_client()?;

    let resp = client
        .post(parsed)
        .form(&[("content", &sanitized)])
        .send()
        .context("Failed to send log to mclo.gs API")?;

    if !resp.status().is_success() {
        bail!("mclo.gs API returned HTTP status {}", resp.status());
    }

    let body = crate::system::http::read_limited_bytes(resp, MCLOGS_RESPONSE_LIMIT, None)
        .context("Failed to read mclo.gs response body")?;
    let result: McLogsResponse =
        serde_json::from_slice(&body).context("Failed to parse mclo.gs JSON response")?;

    if !result.success {
        let err = result.error.unwrap_or_else(|| "Unknown error".into());
        bail!("mclo.gs upload rejected: {err}");
    }

    result.url.context("mclo.gs response did not include a URL")
}

fn validate_mclogs_url(url: &Url) -> Result<()> {
    let is_https = url.scheme() == "https";
    #[cfg(test)]
    let is_loopback = url.scheme() == "http"
        && matches!(url.host_str(), Some("127.0.0.1" | "localhost" | "[::1]"));
    #[cfg(not(test))]
    let is_loopback = false;
    ensure!(is_https || is_loopback, "mclo.gs API URL must use HTTPS");
    Ok(())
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

    #[test]
    fn anonymizes_slashes_spaces_unix_users_and_token_variants() {
        let raw = concat!(
            "WinFwd: C:/Users/John Doe/AppData/Roaming/Prism\n",
            "WinSpc: C:\\Users\\Jane Doe\\AppData\\Local\n",
            "MacUsr: /Users/John Doe/Library/Application Support/Prism\n",
            "LinUsr: /home/alice/.local/share/Prism\n",
            "UrlKeep: https://example.com/home/public/file\n",
            "Args: --accessToken=\"secretToken1234\" --accessToken=otherSecret99\n",
            "Json: {\"access_token\": \"jsonSecret5678\", \"Authorization\": \"Bearer bearerSecret12\"}\n",
            "Sess: session:0123456789abcdef0123456789abcdef\n",
        );
        let clean = anonymize_log(raw);
        assert!(!clean.contains("John Doe"), "{clean}");
        assert!(!clean.contains("Jane Doe"), "{clean}");
        assert!(!clean.contains("alice"), "{clean}");
        assert!(!clean.contains("secretToken1234"), "{clean}");
        assert!(!clean.contains("otherSecret99"), "{clean}");
        assert!(!clean.contains("jsonSecret5678"), "{clean}");
        assert!(!clean.contains("bearerSecret12"), "{clean}");
        assert!(!clean.contains("0123456789abcdef0123456789abcdef"), "{clean}");
        assert!(clean.contains("/Users/<user>/Library/Application Support/Prism"), "{clean}");
        assert!(clean.contains("C:/Users/<user>/AppData/Roaming/Prism"), "{clean}");
        assert!(clean.contains("/home/<user>/.local/share/Prism"), "{clean}");
        assert!(clean.contains("https://example.com/home/public/file"), "{clean}");
    }

    #[test]
    fn upload_log_enforces_https_and_bounded_response() -> Result<()> {
        use std::io::{BufRead, BufReader, Write};
        use std::net::TcpListener;

        {
            let _env = crate::build_config::tests::EnvVarGuard::set(
                "PRISM_MCLOGS_API_URL",
                "http://example.invalid/1/log",
            );
            let err = upload_log("hello log").unwrap_err();
            assert!(err.to_string().contains("HTTPS"), "unexpected: {err}");
        }

        let listener = TcpListener::bind("127.0.0.1:0")?;
        let url = format!("http://{}/1/log", listener.local_addr()?);
        let worker = std::thread::spawn(move || {
            let responses = [
                (
                    "HTTP/1.1 200 OK\r\nContent-Length: 42\r\nConnection: close\r\n\r\n",
                    r#"{"success":true,"url":"https://mclo.gs/a"}"#,
                ),
                (
                    "HTTP/1.1 200 OK\r\nContent-Length: 5242880\r\nConnection: close\r\n\r\n",
                    "",
                ),
            ];
            for (head, body) in responses {
                let (mut stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(&mut stream);
                let mut line = String::new();
                while reader.read_line(&mut line).unwrap() > 0 {
                    if line == "\r\n" || line == "\n" {
                        break;
                    }
                    line.clear();
                }
                let _ = write!(stream, "{head}{body}");
            }
        });

        let _env = crate::build_config::tests::EnvVarGuard::set("PRISM_MCLOGS_API_URL", &url);
        assert_eq!(upload_log("hello log")?, "https://mclo.gs/a");
        assert!(upload_log("hello log").is_err());
        worker.join().unwrap();
        Ok(())
    }
}

