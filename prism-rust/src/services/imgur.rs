//! Anonymous screenshot and hidden album upload via the Imgur v3 API.

use std::{
    fs::{self, File},
    io::{self, Read},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use anyhow::{Context, Result, bail, ensure};
use reqwest::blocking::{Client, Response, multipart::{Form, Part}};
use serde::de::DeserializeOwned;
use serde::Deserialize;

use crate::build_config;
use crate::system::http;
use crate::system::progress::TaskProgress;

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
pub(crate) fn upload_screenshots_with_progress(
    paths: &[PathBuf],
    progress: Option<&Arc<TaskProgress>>,
) -> Result<String> {
    check_cancelled(progress)?;
    ensure!(!paths.is_empty(), "No screenshots selected to upload");
    let client_id = build_config::imgur_client_id()
        .context("Imgur uploads require a client ID. Set PRISM_IMGUR_CLIENT_ID before starting the launcher.")?;
    upload_screenshots_with_progress_using(
        &http::api_client()?,
        paths,
        &build_config::endpoints::imgur_api(),
        &client_id,
        progress,
    )
}

fn check_cancelled(progress: Option<&Arc<TaskProgress>>) -> Result<()> {
    ensure!(
        !progress.is_some_and(|p| p.is_cancelled()),
        "Screenshot upload cancelled"
    );
    Ok(())
}

fn upload_screenshots_with_progress_using(
    client: &Client,
    paths: &[PathBuf],
    base: &str,
    client_id: &str,
    progress: Option<&Arc<TaskProgress>>,
) -> Result<String> {
    check_cancelled(progress)?;
    ensure!(!paths.is_empty(), "No screenshots selected to upload");
    let base = base.trim_end_matches('/');
    let auth = format!("Client-ID {client_id}");

    if let [path] = paths {
        let file_name = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("screenshot.png");
        if let Some(p) = progress {
            p.set_multi_step(false);
            p.set_status("Uploading screenshot...");
            p.set_details(format!("Uploading {file_name} to Imgur"));
            p.set_progress(0, None);
        }
        check_cancelled(progress)?;
        let item = upload_single_image(client, base, &auth, path, progress)?;
        check_cancelled(progress)?;
        if let Some(p) = progress {
            p.set_progress(1, Some(1));
        }
        return Ok(item
            .link
            .filter(|l| !l.trim().is_empty())
            .unwrap_or_else(|| format!("https://imgur.com/{}", item.id)));
    }

    let total = (paths.len() + 1) as u64;
    if let Some(p) = progress {
        p.set_multi_step(true);
        p.set_status("Uploading screenshots...");
        p.set_progress(0, Some(total));
        p.set_details(format!("0 out of {total} complete"));
    }

    let mut deletehashes = Vec::with_capacity(paths.len());
    for (idx, path) in paths.iter().enumerate() {
        check_cancelled(progress)?;
        let file_name = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("screenshot.png");
        let step = progress.map(|p| p.begin_step(format!("Uploading {file_name}")));
        match upload_single_image(client, base, &auth, path, progress) {
            Ok(item) => {
                if let Some(s) = step {
                    s.finish_ok();
                }
                deletehashes.push(item.deletehash);
                let done = (idx + 1) as u64;
                if let Some(p) = progress {
                    p.set_progress(done, Some(total));
                    p.set_details(format!("{done} out of {total} complete"));
                }
            }
            Err(err) => {
                if let Some(s) = step {
                    s.finish_err();
                }
                check_cancelled(progress)?;
                return Err(err);
            }
        }
    }

    check_cancelled(progress)?;
    let album_step = progress.map(|p| p.begin_step("Creating hidden Imgur album...".to_owned()));
    let album_result = (|| -> Result<ImgurResponse<ImgurAlbumData>> {
        check_cancelled(progress)?;
        let response = client
            .post(format!("{base}/album"))
            .timeout(REQUEST_TIMEOUT.max(http::configured_timeout()))
            .header("Authorization", &auth)
            .form(&[
                ("deletehashes", deletehashes.join(",")),
                ("privacy", "hidden".to_owned()),
            ])
            .send()
            .context("Create Imgur album")?
            .error_for_status()
            .context("Imgur album request failed")?;
        decode_response(response, progress).context("Decode Imgur album response")
    })();

    let parsed = match album_result {
        Ok(parsed) => {
            if let Some(s) = album_step {
                s.finish_ok();
            }
            if let Some(p) = progress {
                p.set_progress(total, Some(total));
                p.set_details(format!("{total} out of {total} complete"));
            }
            parsed
        }
        Err(err) => {
            if let Some(s) = album_step {
                s.finish_err();
            }
            check_cancelled(progress)?;
            return Err(err);
        }
    };

    Ok(parsed
        .data
        .link
        .filter(|l| !l.trim().is_empty())
        .unwrap_or_else(|| format!("https://imgur.com/a/{}", parsed.data.id)))
}

struct CancellableReader<R> {
    inner: R,
    progress: Option<Arc<TaskProgress>>,
}

impl<R: Read> Read for CancellableReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.progress.as_ref().is_some_and(|p| p.is_cancelled()) {
            return Err(io::Error::other("Screenshot upload cancelled"));
        }
        let n = self.inner.read(buf)?;
        if self.progress.as_ref().is_some_and(|p| p.is_cancelled()) {
            return Err(io::Error::other("Screenshot upload cancelled"));
        }
        Ok(n)
    }
}

fn upload_single_image(
    client: &Client,
    base: &str,
    auth: &str,
    path: &Path,
    progress: Option<&Arc<TaskProgress>>,
) -> Result<ImgurImageData> {
    check_cancelled(progress)?;
    let meta = fs::symlink_metadata(path).with_context(|| format!("Stat {}", path.display()))?;
    ensure!(meta.is_file(), "Screenshot is not a regular file");
    ensure!(meta.len() <= MAX_UPLOAD_BYTES, "Screenshot exceeds 64 MiB limit");
    let file = File::open(path)?;
    let file_name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("screenshot.png")
        .to_owned();
    let reader = CancellableReader {
        inner: file.take(meta.len()),
        progress: progress.map(Arc::clone),
    };
    let image = Part::reader_with_length(reader, meta.len())
        .file_name(file_name)
        .mime_str("image/png")?;
    let send_res = client
        .post(format!("{base}/image"))
        .timeout(REQUEST_TIMEOUT.max(http::configured_timeout()))
        .header("Authorization", auth)
        .multipart(Form::new().part("image", image))
        .send();
    let response = match send_res {
        Ok(resp) => resp,
        Err(err) => {
            if progress.is_some_and(|p| p.is_cancelled()) {
                bail!("Screenshot upload cancelled");
            }
            return Err(err).with_context(|| format!("Upload {} to Imgur", path.display()));
        }
    };
    let response = response
        .error_for_status()
        .context("Imgur image upload failed")?;
    let parsed: ImgurResponse<ImgurImageData> =
        decode_response(response, progress).context("Decode Imgur image response")?;
    Ok(parsed.data)
}

fn decode_response<T: DeserializeOwned>(
    response: Response,
    progress: Option<&Arc<TaskProgress>>,
) -> Result<T> {
    let body = http::read_limited_bytes(
        response,
        MAX_RESPONSE_BYTES,
        progress.map(|p| p.cancelled_flag()),
    )?;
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
        let image_url = upload_screenshots_with_progress_using(
            &client,
            std::slice::from_ref(&shot1),
            &base,
            "test-client-id",
            None,
        )?;
        assert_eq!(image_url, "https://i.imgur.com/img1.png");
        let album_url = upload_screenshots_with_progress_using(
            &client,
            &[shot1, shot2],
            &base,
            "test-client-id",
            None,
        )?;
        server.join().unwrap()?;
        assert_eq!(album_url, "https://imgur.com/a/alb9");
        Ok(())
    }

    #[test]
    fn upload_screenshots_with_progress_reports_steps_and_aborts_before_remaining_requests() -> Result<()> {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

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
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line)?;
                    let trimmed = line.trim();
                    if trimmed.is_empty() {
                        break;
                    }
                    if let Some((k, v)) = trimmed.split_once(':')
                        && k.eq_ignore_ascii_case("Content-Length")
                    {
                        content_len = v.trim().parse().unwrap_or(0);
                    }
                }
                let mut body = vec![0_u8; content_len];
                reader.read_exact(&mut body)?;

                let resp_json = match idx {
                    0 | 1 => r#"{"data":{"id":"img1","link":"https://i.imgur.com/img1.png","deletehash":"dh1"}}"#,
                    2 => r#"{"data":{"id":"img2","link":"https://i.imgur.com/img2.png","deletehash":"dh2"}}"#,
                    _ => r#"{"data":{"id":"alb9","link":"https://imgur.com/a/alb9"}}"#,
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

        // 1. Single screenshot sets non-multistep status, details, and 1/1 progress.
        let single_prog = crate::system::progress::TaskProgress::noop();
        let single_url = upload_screenshots_with_progress_using(
            &client,
            std::slice::from_ref(&shot1),
            &base,
            "test-client-id",
            Some(&single_prog),
        )?;
        assert_eq!(single_url, "https://i.imgur.com/img1.png");
        let single_snap = single_prog.snapshot();
        assert!(!single_snap.is_multi_step);
        assert_eq!(single_snap.status, "Uploading screenshot...");
        assert_eq!(single_snap.details, "Uploading shot1.png to Imgur");
        assert_eq!(single_snap.current, 1);
        assert_eq!(single_snap.total, Some(1));

        // 2. Multi-screenshot drives N+1 steps (images + album) and completes at N+1.
        let multi_prog = crate::system::progress::TaskProgress::noop();
        let album_url = upload_screenshots_with_progress_using(
            &client,
            &[shot1.clone(), shot2.clone()],
            &base,
            "test-client-id",
            Some(&multi_prog),
        )?;
        server.join().unwrap()?;
        assert_eq!(album_url, "https://imgur.com/a/alb9");
        let multi_snap = multi_prog.snapshot();
        assert!(multi_snap.is_multi_step);
        assert_eq!(multi_snap.current, 3);
        assert_eq!(multi_snap.total, Some(3));
        assert_eq!(multi_snap.details, "3 out of 3 complete");
        assert_eq!(multi_snap.steps.len(), 3);
        assert_eq!(multi_snap.steps[0].status, "Uploading shot1.png");
        assert_eq!(multi_snap.steps[1].status, "Uploading shot2.png");
        assert_eq!(multi_snap.steps[2].status, "Creating hidden Imgur album...");
        assert!(
            multi_snap
                .steps
                .iter()
                .all(|s| s.state == crate::system::progress::TaskStepState::Succeeded)
        );

        // 3. Abort after image 1 prevents image 2 and /album requests.
        let listener2 = TcpListener::bind("127.0.0.1:0")?;
        let port2 = listener2.local_addr()?.port();
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_s = Arc::clone(&hits);
        let abort_prog = crate::system::progress::TaskProgress::noop();
        let abort_s = Arc::clone(&abort_prog);
        let srv2 = std::thread::spawn(move || -> Result<()> {
            let (mut stream, _) = listener2.accept()?;
            let mut reader = BufReader::new(stream.try_clone()?);
            let mut line = String::new();
            let mut content_len = 0_usize;
            while reader.read_line(&mut line)? > 0 {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    break;
                }
                if let Some((k, v)) = trimmed.split_once(':')
                    && k.eq_ignore_ascii_case("Content-Length")
                {
                    content_len = v.trim().parse().unwrap_or(0);
                }
                line.clear();
            }
            let mut body = vec![0_u8; content_len];
            reader.read_exact(&mut body)?;
            hits_s.fetch_add(1, Ordering::Relaxed);
            abort_s.abort();
            let resp_json =
                r#"{"data":{"id":"img1","link":"https://i.imgur.com/img1.png","deletehash":"dh1"}}"#;
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                resp_json.len(),
                resp_json
            )?;
            Ok(())
        });

        let base2 = format!("http://127.0.0.1:{port2}/");
        let err = upload_screenshots_with_progress_using(
            &client,
            &[shot1, shot2],
            &base2,
            "test-client-id",
            Some(&abort_prog),
        )
        .unwrap_err();
        srv2.join().unwrap()?;
        assert!(err.to_string().to_ascii_lowercase().contains("cancel"), "got {err:#}");
        assert_eq!(hits.load(Ordering::Relaxed), 1);
        Ok(())
    }
}
