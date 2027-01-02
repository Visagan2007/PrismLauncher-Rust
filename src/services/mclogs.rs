use anyhow::{Context, Result, bail, ensure};
use regex::Regex;
use reqwest::Url;
use serde::Deserialize;
use std::sync::LazyLock;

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
static PROXY_HEADER_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(\bproxy-authorization[ \t]*:[ \t]*)[^\r\n]+").unwrap()
});
static PROXY_PASSWORD_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)(\bproxy[_-]?pass(?:word)?["']?[ \t]*[:=][ \t]*)(?:"[^"\r\n]*"|'[^'\r\n]*'|[^\s,;}]+)"#).unwrap()
});
static URL_CREDENTIALS_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)((?:https?|socks5h?)://)[^/\s?#@]+@").unwrap()
});

#[derive(Debug, Deserialize)]
struct McLogsResponse {
    success: bool,
    url: Option<String>,
    #[serde(default)]
    error: Option<String>,
}

/// Anonymizes log content by stripping user paths and sensitive tokens
pub fn anonymize_log(log: &str) -> String {
    // 1. Replace Windows user directory paths: C:\Users\<Username>\ or C:/Users/<Username>/
    let res = WIN_PATH_RE.replace_all(log, "${1}${2}Users${3}********${4}");

    // 2. Replace Unix home paths while preserving /home/ vs /Users/
    let res = UNIX_PATH_RE.replace_all(&res, "${1}${2}********${3}");

    // 3. Mask access tokens, bearer tokens, and refresh tokens
    let res = TOKEN_RE.replace_all(&res, "${1}${2}<redacted>");

    // 4. Mask UUIDs and Minecraft session ID lines
    let res = SESSION_RE.replace_all(&res, "session:<redacted>");
    let res = SESSION_ID_LOG_RE.replace_all(&res, "(Session ID is <redacted>)");
    let res = PROXY_HEADER_RE.replace_all(&res, "${1}<redacted>");
    let res = PROXY_PASSWORD_RE.replace_all(&res, "${1}<redacted>");
    let res = URL_CREDENTIALS_RE.replace_all(&res, "${1}<redacted>@");

    res.into_owned()
}

pub(crate) fn paste_endpoint(service: &str) -> Option<(&'static str, &'static str)> {
    Some(match service {
        "0x0.st" | "nullpointer" => ("https://0x0.st", ""),
        "hastebin" => ("https://hst.sh", "/documents"),
        "paste.gg" => ("https://paste.gg", "/api/v1/pastes"),
        "mclo.gs" => ("https://api.mclo.gs", "/1/log"),
        _ => return None,
    })
}

pub(crate) fn upload_paste(service: &str, base_url: &str, log_text: &str) -> Result<String> {
    if log_text.trim().is_empty() {
        bail!("Cannot upload an empty log.");
    }

    let (default_base, path) = paste_endpoint(service)
        .with_context(|| format!("Unknown paste service: {service}"))?;
    let configured_base = base_url.trim().trim_end_matches('/');
    let base = if configured_base.is_empty() { default_base } else { configured_base };
    let endpoint = match service {
        "mclo.gs" if base == default_base => crate::build_config::endpoints::mclogs_api(),
        "paste.gg" if base == default_base => "https://api.paste.gg/v1/pastes".to_owned(),
        _ => format!("{base}{path}"),
    };
    let endpoint = Url::parse(&endpoint).context("Invalid paste service URL")?;
    validate_paste_url(&endpoint)?;

    let log = anonymize_log(log_text);
    let request = crate::system::http::api_client()?.post(endpoint);
    let request = match service {
        "0x0.st" | "nullpointer" => request.multipart(
            reqwest::blocking::multipart::Form::new().part(
                "file",
                reqwest::blocking::multipart::Part::text(log)
                    .file_name("log.txt")
                    .mime_str("text/plain")?,
            ),
        ),
        "hastebin" => request.header(reqwest::header::CONTENT_TYPE, "text/plain").body(log),
        "paste.gg" => request.json(&serde_json::json!({
            "expires": jiff::Timestamp::now().checked_add(std::time::Duration::from_secs(100 * 86_400))?.to_string(),
            "files": [{"name": "log.txt", "content": {"format": "text", "value": log}}],
        })),
        _ => request.form(&[("content", log)]),
    };
    let response = request.send().with_context(|| format!("Upload log to {service}"))?;
    if !response.status().is_success() {
        bail!("{service} returned HTTP status {}", response.status());
    }
    let body = crate::system::http::read_limited_bytes(response, MCLOGS_RESPONSE_LIMIT, None)
        .with_context(|| format!("Read response from {service}"))?;
    parse_paste_response(service, base, &body)
}

fn parse_paste_response(service: &str, base: &str, body: &[u8]) -> Result<String> {
    let link = match service {
        "0x0.st" | "nullpointer" => std::str::from_utf8(body)?.trim().to_owned(),
        "hastebin" => {
            let payload: serde_json::Value = serde_json::from_slice(body)?;
            let key = payload["key"].as_str().filter(|key| !key.is_empty()).context("Missing paste key")?;
            format!("{base}/{key}")
        }
        "paste.gg" => {
            let payload: serde_json::Value = serde_json::from_slice(body)?;
            ensure!(payload["status"] == "success", "paste.gg upload rejected: {}", payload["message"]);
            let id = payload["result"]["id"].as_str().filter(|id| !id.is_empty()).context("Missing paste ID")?;
            format!("{base}/p/anonymous/{id}")
        }
        _ => {
            let result: McLogsResponse = serde_json::from_slice(body).context("Invalid mclo.gs response")?;
            ensure!(result.success, "mclo.gs upload rejected: {}", result.error.as_deref().unwrap_or("Unknown error"));
            result.url.context("mclo.gs response did not include a URL")?
        }
    };
    let parsed = Url::parse(&link).context("Invalid paste URL returned by service")?;
    validate_paste_url(&parsed)?;
    Ok(link)
}

fn validate_paste_url(url: &Url) -> Result<()> {
    let is_https = url.scheme() == "https";
    #[cfg(test)]
    let is_loopback = url.scheme() == "http"
        && matches!(url.host_str(), Some("127.0.0.1" | "localhost" | "[::1]"));
    #[cfg(not(test))]
    let is_loopback = false;
    ensure!(is_https || is_loopback, "Paste service URL must use HTTPS");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_paste_urls_for_each_provider() -> Result<()> {
        assert_eq!(parse_paste_response("0x0.st", "https://0x0.st", b"https://0x0.st/log\n")?, "https://0x0.st/log");
        assert_eq!(parse_paste_response("hastebin", "https://paste.example", br#"{"key":"sample"}"#)?, "https://paste.example/sample");
        assert_eq!(
            parse_paste_response("paste.gg", "https://paste.gg", br#"{"status":"success","result":{"id":"abc"}}"#)?,
            "https://paste.gg/p/anonymous/abc",
        );
        assert_eq!(
            parse_paste_response("mclo.gs", "https://api.mclo.gs", br#"{"success":true,"url":"https://mclo.gs/abc"}"#)?,
            "https://mclo.gs/abc",
        );
        assert!(parse_paste_response("mclo.gs", "https://api.mclo.gs", br#"{"success":false,"error":"Denied"}"#).is_err());
        assert!(parse_paste_response("0x0.st", "https://0x0.st", b"file:///tmp/log").is_err());
        Ok(())
    }

    #[test]
    fn anonymizes_sensitive_paths_and_tokens() {
        let raw = "Loading from C:\\Users\\Visagan\\AppData\\Roaming\\PrismLauncher\nStarting Minecraft with --accessToken eyJhbGciOiJIUzI1NiJ9.somerandomtokenhere\n";
        let clean = anonymize_log(raw);
        assert!(!clean.contains("Visagan"));
        assert!(!clean.contains("somerandomtokenhere"));
        assert!(clean.contains("********"));
        assert!(clean.contains("<redacted>"));
    }

    #[test]
    fn anonymizes_proxy_settings_and_urls_without_removing_the_host() {
        let input = concat!(
            "Proxy endpoint http://demo-user:sample-secret@proxy.example:3128\n",
            "-Dhttps.proxyPassword=sample-setting\n",
            "Proxy-Authorization: Basic sample-header\n",
        );
        let cleaned = anonymize_log(input);
        assert!(!cleaned.contains("demo-user"));
        assert!(!cleaned.contains("sample-"));
        assert!(cleaned.contains("proxy.example:3128"));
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
        assert!(clean.contains("/Users/********/Library/Application Support/Prism"), "{clean}");
        assert!(clean.contains("C:/Users/********/AppData/Roaming/Prism"), "{clean}");
        assert!(clean.contains("/home/********/.local/share/Prism"), "{clean}");
        assert!(clean.contains("https://example.com/home/public/file"), "{clean}");
    }

    #[test]
    fn custom_paste_services_send_redacted_content_in_their_wire_formats() -> Result<()> {
        use std::io::{BufRead, BufReader, Read, Write};
        use std::net::TcpListener;

        for (service, path, mime, reply, link) in [
            ("0x0.st", "/custom", "multipart/form-data", "https://0x0.st/a\n", "https://0x0.st/a"),
            ("hastebin", "/custom/documents", "text/plain", r#"{"key":"a"}"#, "/custom/a"),
            ("paste.gg", "/custom/api/v1/pastes", "application/json",
                r#"{"status":"success","result":{"id":"a"}}"#, "/custom/p/anonymous/a"),
            ("mclo.gs", "/custom/1/log", "application/x-www-form-urlencoded",
                r#"{"success":true,"url":"https://mclo.gs/a"}"#, "https://mclo.gs/a"),
        ] {
            let listener = TcpListener::bind("127.0.0.1:0")?;
            let origin = format!("http://{}", listener.local_addr()?);
            let worker = std::thread::spawn(move || -> Result<(String, String)> {
                let (mut stream, _) = listener.accept()?;
                stream.set_read_timeout(Some(std::time::Duration::from_secs(3)))?;
                let mut reader = BufReader::new(&mut stream);
                let mut headers = String::new();
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line)? == 0 || line == "\r\n" {
                        break;
                    }
                    headers.push_str(&line);
                }
                let lower = headers.to_ascii_lowercase();
                let length = lower.lines().find_map(|line| line.strip_prefix("content-length:"))
                    .context("Missing content length")?.trim().parse()?;
                let mut body = vec![0; length];
                reader.read_exact(&mut body)?;
                write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}", reply.len())?;
                Ok((headers, String::from_utf8(body)?))
            });
            let result = upload_paste(service, &format!("{origin}/custom"), "token=secret123")?;
            let (headers, body) = worker.join().expect("paste fixture thread")?;
            assert!(headers.starts_with(&format!("POST {path} HTTP/1.1")));
            assert!(headers.to_ascii_lowercase().contains(&format!("content-type: {mime}")));
            assert!(!body.contains("secret123"));
            if service == "paste.gg" {
                let data: serde_json::Value = serde_json::from_str(&body)?;
                assert_eq!(data["files"][0]["name"], "log.txt");
                assert_eq!(data["files"][0]["content"]["value"], "token=<redacted>");
            } else if service == "mclo.gs" {
                assert_eq!(body, "content=token%3D%3Credacted%3E");
            } else {
                assert!(body.contains("token=<redacted>"));
            }
            let expected = if link.starts_with('/') { format!("{origin}{link}") } else { link.to_owned() };
            assert_eq!(result, expected);
        }
        Ok(())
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
            let err = upload_paste("mclo.gs", "", "hello log").unwrap_err();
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
        assert_eq!(upload_paste("mclo.gs", "", "hello log")?, "https://mclo.gs/a");
        assert!(upload_paste("mclo.gs", "", "hello log").is_err());
        worker.join().unwrap();
        Ok(())
    }
}

