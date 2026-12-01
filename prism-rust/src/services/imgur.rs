//! Anonymous screenshot and hidden album upload via the Imgur v3 API.

use std::{
    fs::{self, File},
    io::Read,
    path::{Path, PathBuf},
    time::Duration,
};

use anyhow::{Context, Result, ensure};
use serde::Deserialize;

use crate::build_config;

const MAX_UPLOAD_BYTES: u64 = 64 * 1024 * 1024;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Deserialize)]
struct ImgurResponse<T> {
    data: T,
}

#[derive(Deserialize)]
struct ImgurImageData {
    id: String,
    link: Option<String>,
    deletehash: String,
}

#[derive(Deserialize)]
struct ImgurAlbumData {
    id: String,
    link: Option<String>,
}

/// Uploads one or more screenshot PNG files anonymously to Imgur and returns the shareable link.
///
/// Multiple screenshots are uploaded individually and grouped into a hidden Imgur album,
/// matching upstream `ImgurAlbumCreation` + `Screenshot::upload`.
pub(crate) fn upload_screenshots(paths: &[PathBuf]) -> Result<String> {
    upload_screenshots_to(paths, &build_config::endpoints::imgur_api())
}

fn upload_screenshots_to(paths: &[PathBuf], base: &str) -> Result<String> {
    ensure!(!paths.is_empty(), "No screenshots selected to upload");
    let client_id = build_config::imgur_client_id()
        .context("Imgur uploads require a client ID. Set PRISM_IMGUR_CLIENT_ID before starting the launcher.")?;
    let client = reqwest::blocking::Client::builder()
        .timeout(REQUEST_TIMEOUT)
        .user_agent(build_config::user_agent())
        .build()
        .context("Build HTTP client")?;
    let base = base.trim_end_matches('/');
    let auth = format!("Client-ID {client_id}");

    let mut uploaded = Vec::with_capacity(paths.len());
    for path in paths {
        uploaded.push(upload_single_image(&client, base, &auth, path)?);
    }

    if uploaded.len() == 1 {
        let item = uploaded.into_iter().next().unwrap();
        return Ok(item
            .link
            .filter(|l| !l.trim().is_empty())
            .unwrap_or_else(|| format!("https://imgur.com/{}", item.id)));
    }

    let deletehashes: String = uploaded
        .iter()
        .map(|u| u.deletehash.as_str())
        .collect::<Vec<_>>()
        .join(",");
    let response = client
        .post(format!("{base}/album"))
        .header("Authorization", &auth)
        .form(&[("deletehashes", deletehashes.as_str()), ("privacy", "hidden")])
        .send()
        .context("Create Imgur album")?
        .error_for_status()
        .context("Imgur album request failed")?;
    let parsed: ImgurResponse<ImgurAlbumData> =
        response.json().context("Decode Imgur album response")?;
    Ok(parsed
        .data
        .link
        .filter(|l| !l.trim().is_empty())
        .unwrap_or_else(|| format!("https://imgur.com/a/{}", parsed.data.id)))
}

fn upload_single_image(
    client: &reqwest::blocking::Client,
    base: &str,
    auth: &str,
    path: &Path,
) -> Result<ImgurImageData> {
    let meta = fs::symlink_metadata(path).with_context(|| format!("Stat {}", path.display()))?;
    ensure!(meta.is_file(), "Screenshot is not a regular file");
    ensure!(meta.len() <= MAX_UPLOAD_BYTES, "Screenshot exceeds 64 MiB limit");
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    File::open(path)?
        .take(MAX_UPLOAD_BYTES + 1)
        .read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 <= MAX_UPLOAD_BYTES, "Screenshot exceeds 64 MiB limit");

    let boundary = format!(
        "----PrismRustBoundary{:016x}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(1)
    );
    let file_name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("screenshot.png");
    let body = build_multipart_image_body(&boundary, file_name, &bytes);
    let response = client
        .post(format!("{base}/image"))
        .header("Authorization", auth)
        .header("Content-Type", format!("multipart/form-data; boundary={boundary}"))
        .body(body)
        .send()
        .with_context(|| format!("Upload {} to Imgur", path.display()))?
        .error_for_status()
        .context("Imgur image upload failed")?;
    let parsed: ImgurResponse<ImgurImageData> =
        response.json().context("Decode Imgur image response")?;
    Ok(parsed.data)
}

fn build_multipart_image_body(boundary: &str, filename: &str, bytes: &[u8]) -> Vec<u8> {
    let safe_name: String = filename
        .chars()
        .map(|c| match c {
            '"' | '\r' | '\n' => '_',
            c => c,
        })
        .collect();
    let header = format!(
        "--{boundary}\r\nContent-Disposition: form-data; name=\"image\"; filename=\"{safe_name}\"\r\nContent-Type: image/png\r\n\r\n"
    );
    let footer = format!("\r\n--{boundary}--\r\n");
    let mut out = Vec::with_capacity(header.len() + bytes.len() + footer.len());
    out.extend_from_slice(header.as_bytes());
    out.extend_from_slice(bytes);
    out.extend_from_slice(footer.as_bytes());
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{BufRead, BufReader, Write as _},
        net::TcpListener,
    };

    #[test]
    fn builds_valid_multipart_body_and_uploads_single_and_album() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let shot1 = dir.path().join("shot1.png");
        let shot2 = dir.path().join("shot2.png");
        fs::write(&shot1, b"png-1")?;
        fs::write(&shot2, b"png-2")?;

        let listener = TcpListener::bind("127.0.0.1:0")?;
        let port = listener.local_addr()?.port();
        let server = std::thread::spawn(move || -> Result<()> {
            for idx in 0..3_usize {
                let (mut stream, _) = listener.accept()?;
                let mut reader = BufReader::new(stream.try_clone()?);
                let mut request_line = String::new();
                reader.read_line(&mut request_line)?;
                let mut content_len = 0_usize;
                let mut has_auth = false;
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line)?;
                    let trimmed = line.trim();
                    if trimmed.is_empty() {
                        break;
                    }
                    if let Some((k, v)) = trimmed.split_once(':') {
                        if k.eq_ignore_ascii_case("Content-Length") {
                            content_len = v.trim().parse().unwrap_or(0);
                        } else if k.eq_ignore_ascii_case("Authorization") {
                            has_auth = v.trim() == "Client-ID test-client-id";
                        }
                    }
                }
                assert!(has_auth);
                let mut body = vec![0_u8; content_len];
                reader.read_exact(&mut body)?;

                let resp_json = match idx {
                    0 => {
                        assert!(request_line.starts_with("POST /image "));
                        assert!(body.windows(5).any(|w| w == b"png-1"));
                        r#"{"data":{"id":"img1","link":"https://i.imgur.com/img1.png","deletehash":"dh1"}}"#
                    }
                    1 => {
                        assert!(request_line.starts_with("POST /image "));
                        assert!(body.windows(5).any(|w| w == b"png-2"));
                        r#"{"data":{"id":"img2","link":"https://i.imgur.com/img2.png","deletehash":"dh2"}}"#
                    }
                    _ => {
                        assert!(request_line.starts_with("POST /album "));
                        let s = String::from_utf8_lossy(&body);
                        assert!(s.contains("dh1%2Cdh2") || s.contains("dh1,dh2"));
                        assert!(s.contains("privacy=hidden"));
                        r#"{"data":{"id":"alb9","link":"https://imgur.com/a/alb9"}}"#
                    }
                };
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
                    resp_json.len(),
                    resp_json
                )?;
            }
            Ok(())
        });

        let _env = build_config::tests::EnvVarGuard::set("PRISM_IMGUR_CLIENT_ID", "  test-client-id  ");
        let album_url = upload_screenshots_to(&[shot1, shot2], &format!("http://127.0.0.1:{port}/"))?;
        server.join().unwrap()?;
        assert_eq!(album_url, "https://imgur.com/a/alb9");
        Ok(())
    }
}
