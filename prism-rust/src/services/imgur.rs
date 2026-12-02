//! Anonymous screenshot and hidden album upload via the Imgur v3 API.

use std::{
    fs::{self, File},
    io::Read,
    path::{Path, PathBuf},
    time::Duration,
};

use anyhow::{Context, Result, ensure};
use reqwest::blocking::{Client, Response, multipart::{Form, Part}};
use serde::de::DeserializeOwned;
use serde::Deserialize;

use crate::build_config;
use crate::system::http;

const MAX_UPLOAD_BYTES: u64 = 64 * 1024 * 1024;
const MAX_RESPONSE_BYTES: u64 = 1024 * 1024;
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
    ensure!(!paths.is_empty(), "No screenshots selected to upload");
    let client_id = build_config::imgur_client_id()
        .context("Imgur uploads require a client ID. Set PRISM_IMGUR_CLIENT_ID before starting the launcher.")?;
    upload_screenshots_with(&http::api_client()?, paths, &build_config::endpoints::imgur_api(), &client_id)
}

fn upload_screenshots_with(client: &Client, paths: &[PathBuf], base: &str, client_id: &str) -> Result<String> {
    let base = base.trim_end_matches('/');
    let auth = format!("Client-ID {client_id}");

    if let [path] = paths {
        let item = upload_single_image(client, base, &auth, path)?;
        return Ok(item
            .link
            .filter(|l| !l.trim().is_empty())
            .unwrap_or_else(|| format!("https://imgur.com/{}", item.id)));
    }

    let mut deletehashes = Vec::with_capacity(paths.len());
    for path in paths {
        deletehashes.push(upload_single_image(client, base, &auth, path)?.deletehash);
    }
    let response = client
        .post(format!("{base}/album"))
        .timeout(REQUEST_TIMEOUT.max(http::configured_timeout()))
        .header("Authorization", &auth)
        .form(&[("deletehashes", deletehashes.join(",")), ("privacy", "hidden".to_owned())])
        .send()
        .context("Create Imgur album")?
        .error_for_status()
        .context("Imgur album request failed")?;
    let parsed: ImgurResponse<ImgurAlbumData> =
        decode_response(response).context("Decode Imgur album response")?;
    Ok(parsed
        .data
        .link
        .filter(|l| !l.trim().is_empty())
        .unwrap_or_else(|| format!("https://imgur.com/a/{}", parsed.data.id)))
}

fn upload_single_image(
    client: &Client,
    base: &str,
    auth: &str,
    path: &Path,
) -> Result<ImgurImageData> {
    let meta = fs::symlink_metadata(path).with_context(|| format!("Stat {}", path.display()))?;
    ensure!(meta.is_file(), "Screenshot is not a regular file");
    ensure!(meta.len() <= MAX_UPLOAD_BYTES, "Screenshot exceeds 64 MiB limit");
    let file = File::open(path)?;
    let file_name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("screenshot.png")
        .to_owned();
    let image = Part::reader_with_length(file.take(meta.len()), meta.len())
        .file_name(file_name)
        .mime_str("image/png")?;
    let response = client
        .post(format!("{base}/image"))
        .timeout(REQUEST_TIMEOUT.max(http::configured_timeout()))
        .header("Authorization", auth)
        .multipart(Form::new().part("image", image))
        .send()
        .with_context(|| format!("Upload {} to Imgur", path.display()))?
        .error_for_status()
        .context("Imgur image upload failed")?;
    let parsed: ImgurResponse<ImgurImageData> =
        decode_response(response).context("Decode Imgur image response")?;
    Ok(parsed.data)
}

fn decode_response<T: DeserializeOwned>(response: Response) -> Result<T> {
    let body = http::read_limited_bytes(response, MAX_RESPONSE_BYTES, None)?;
    Ok(serde_json::from_slice(&body)?)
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
            for idx in 0..4_usize {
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
                    0 | 1 => {
                        assert!(request_line.starts_with("POST /image "));
                        assert!(body.windows(5).any(|w| w == b"png-1"));
                        r#"{"data":{"id":"img1","link":"https://i.imgur.com/img1.png","deletehash":"dh1"}}"#
                    }
                    2 => {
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
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    resp_json.len(),
                    resp_json
                )?;
            }
            Ok(())
        });

        let client = http::direct_test_client(Duration::from_secs(5));
        let base = format!("http://127.0.0.1:{port}/");
        let image_url = upload_screenshots_with(&client, std::slice::from_ref(&shot1), &base, "test-client-id")?;
        assert_eq!(image_url, "https://i.imgur.com/img1.png");
        let album_url = upload_screenshots_with(&client, &[shot1, shot2], &base, "test-client-id")?;
        server.join().unwrap()?;
        assert_eq!(album_url, "https://imgur.com/a/alb9");
        Ok(())
    }
}
