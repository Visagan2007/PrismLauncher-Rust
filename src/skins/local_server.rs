use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock, RwLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, ensure};
use rsa::RsaPrivateKey;
use rsa::pkcs1v15::SigningKey;
use rsa::pkcs8::EncodePublicKey;
use rsa::rand_core::OsRng;
use rsa::signature::{SignatureEncoding, Signer};
use serde_json::{Value, json};
use sha1::Sha1;

use crate::minecraft::models::LaunchSkin;
use crate::system::{auth, http};

const MAX_HTTP_HEADER_BYTES: usize = 32 * 1024;
const MAX_HTTP_BODY_BYTES: usize = 64 * 1024;
const MAX_CONNECTION_WORKERS: usize = 8;
const SOCKET_IO_TIMEOUT: Duration = Duration::from_secs(5);
const RSA_KEY_BITS: usize = 2048;
const MOJANG_PUBLIC_KEYS_URL: &str = "https://api.minecraftservices.com/publickeys";
const MOJANG_SESSION_BASE: &str = "https://sessionserver.mojang.com/session/minecraft/profile";
const MOJANG_PROFILE_BY_NAME_BASE: &str = "https://api.mojang.com/users/profiles/minecraft";

struct EphemeralRsaSigner {
    public_key_spki_b64: String,
    signing_key: SigningKey<Sha1>,
}

impl EphemeralRsaSigner {
    fn generate() -> Result<Self> {
        let mut rng = OsRng;
        let private_key =
            RsaPrivateKey::new(&mut rng, RSA_KEY_BITS).context("Generate ephemeral RSA skin key")?;
        let public_key_der = private_key
            .to_public_key()
            .to_public_key_der()
            .context("Encode ephemeral RSA public key")?;
        let public_key_spki_b64 = encode_base64(public_key_der.as_bytes());
        let signing_key = SigningKey::<Sha1>::new(private_key);
        Ok(Self {
            public_key_spki_b64,
            signing_key,
        })
    }
}

fn process_rsa_signer() -> Result<&'static EphemeralRsaSigner> {
    static SIGNER: OnceLock<EphemeralRsaSigner> = OnceLock::new();
    if let Some(existing) = SIGNER.get() {
        return Ok(existing);
    }
    let created = EphemeralRsaSigner::generate()?;
    Ok(SIGNER.get_or_init(|| created))
}

struct ServerState {
    origin: String,
    username: String,
    account_uuid: String,
    offline_uuid: String,
    skin_png: Vec<u8>,
    skin_sha256: String,
    slim: bool,
    cape_png: Option<Vec<u8>>,
    cape_sha256: Option<String>,
    public_key_spki_b64: String,
    signing_key: SigningKey<Sha1>,
    proxy_upstream: bool,
    mojang_public_keys: RwLock<Option<Option<Value>>>,
}

pub(crate) struct LocalSkinServer {
    addr: SocketAddr,
    origin: String,
    #[cfg(test)]
    skin_sha256: String,
    #[cfg(test)]
    cape_sha256: Option<String>,
    shutdown: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl LocalSkinServer {
    pub(crate) fn start(username: &str, uuid: &str, skin: &LaunchSkin) -> Result<Self> {
        Self::start_with_mode(username, uuid, skin, true)
    }

    #[cfg(test)]
    pub(crate) fn start_offline_only(
        username: &str,
        uuid: &str,
        skin: &LaunchSkin,
    ) -> Result<Self> {
        Self::start_with_mode(username, uuid, skin, false)
    }

    fn start_with_mode(
        username: &str,
        uuid: &str,
        skin: &LaunchSkin,
        proxy_upstream: bool,
    ) -> Result<Self> {
        let signer = process_rsa_signer()?;
        let listener =
            TcpListener::bind("127.0.0.1:0").context("Bind local skin service listener")?;
        let addr = listener
            .local_addr()
            .context("Read local skin service address")?;
        let origin = format!("http://{addr}");
        let account_uuid = normalize_uuid_hex(uuid);
        let offline_uuid = normalize_uuid_hex(&auth::offline_session(username).uuid);

        let state = ServerState {
            origin: origin.clone(),
            username: username.to_owned(),
            account_uuid,
            offline_uuid,
            skin_png: skin.skin_png.clone(),
            skin_sha256: skin.skin_sha256.clone(),
            slim: skin.slim,
            cape_png: skin.cape_png.clone(),
            cape_sha256: skin.cape_sha256.clone(),
            public_key_spki_b64: signer.public_key_spki_b64.clone(),
            signing_key: signer.signing_key.clone(),
            proxy_upstream,
            mojang_public_keys: RwLock::new(None),
        };

        let shutdown = Arc::new(AtomicBool::new(false));
        let stop_flag = Arc::clone(&shutdown);
        let handle = thread::Builder::new()
            .name("prism-local-skin-server".to_owned())
            .spawn(move || accept_loop(listener, Arc::new(state), stop_flag))
            .context("Spawn local skin server thread")?;

        Ok(Self {
            addr,
            origin,
            #[cfg(test)]
            skin_sha256: skin.skin_sha256.clone(),
            #[cfg(test)]
            cape_sha256: skin.cape_sha256.clone(),
            shutdown,
            handle: Some(handle),
        })
    }

    #[cfg(test)]
    pub(crate) fn origin(&self) -> &str {
        &self.origin
    }

    pub(crate) fn discovery_url(&self) -> String {
        format!("{}/discovery", self.origin)
    }

    #[cfg(test)]
    pub(crate) fn skin_url(&self) -> String {
        format!("{}/textures/{}", self.origin, self.skin_sha256)
    }

    #[cfg(test)]
    pub(crate) fn cape_url(&self) -> Option<String> {
        self.cape_sha256
            .as_ref()
            .map(|sha| format!("{}/textures/{sha}", self.origin))
    }
}

impl Drop for LocalSkinServer {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::Release);
        let _ = TcpStream::connect_timeout(&self.addr, Duration::from_millis(200));
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn accept_loop(listener: TcpListener, state: Arc<ServerState>, shutdown: Arc<AtomicBool>) {
    let mut workers = Vec::with_capacity(MAX_CONNECTION_WORKERS);
    for incoming in listener.incoming() {
        if shutdown.load(Ordering::Acquire) {
            break;
        }
        let Ok(stream) = incoming else {
            break;
        };
        if shutdown.load(Ordering::Acquire) {
            break;
        }
        workers.retain(|worker: &JoinHandle<()>| !worker.is_finished());
        if workers.len() == MAX_CONNECTION_WORKERS {
            continue;
        }
        let request_state = Arc::clone(&state);
        if let Ok(worker) = thread::Builder::new()
            .name("prism-skin-request".into())
            .spawn(move || handle_connection(stream, &request_state))
        {
            workers.push(worker);
        }
    }
}

fn handle_connection(mut stream: TcpStream, state: &ServerState) {
    let _ = stream.set_write_timeout(Some(SOCKET_IO_TIMEOUT));

    let reader = RequestReader {
        stream: &mut stream,
        deadline: Instant::now() + SOCKET_IO_TIMEOUT,
    };
    let Ok((method, target)) = read_http_request_head(reader) else {
        let _ = write_response(&mut stream, 400, "text/plain", b"Bad Request");
        return;
    };

    let (path, query) = target
        .split_once('?')
        .map_or((target.as_str(), None), |(p, q)| (p, Some(q)));

    match (method.as_str(), path) {
        ("GET", "/discovery") => {
            let doc = discovery_json(&state.origin);
            let bytes = serde_json::to_vec(&doc).unwrap_or_default();
            let _ = write_response(&mut stream, 200, "application/json", &bytes);
        }
        ("GET", "/publickeys") => {
            let doc = build_public_keys_json(state);
            let bytes = serde_json::to_vec(&doc).unwrap_or_default();
            let _ = write_response(&mut stream, 200, "application/json", &bytes);
        }
        ("GET", p) if p.starts_with("/session/minecraft/profile/") => {
            let raw_id = p.trim_start_matches("/session/minecraft/profile/");
            handle_profile_by_id(&mut stream, state, raw_id, query);
        }
        ("GET", p) if p.starts_with("/users/profiles/minecraft/") => {
            let name = p.trim_start_matches("/users/profiles/minecraft/");
            handle_profile_by_name(&mut stream, state, name);
        }
        ("GET", p) if p.starts_with("/textures/") => {
            let id = p
                .trim_start_matches("/textures/")
                .trim_end_matches(".png");
            if id == state.skin_sha256 {
                let _ = write_response(&mut stream, 200, "image/png", &state.skin_png);
            } else if state.cape_sha256.as_deref() == Some(id)
                && let Some(cape) = &state.cape_png
            {
                let _ = write_response(&mut stream, 200, "image/png", cape);
            } else {
                let _ = write_response(&mut stream, 404, "text/plain", b"Not Found");
            }
        }
        ("GET", p) if p.starts_with("/MinecraftSkins/") => {
            let owner = p
                .trim_start_matches("/MinecraftSkins/")
                .trim_end_matches(".png");
            if owner.eq_ignore_ascii_case(&state.username) {
                let _ = write_response(&mut stream, 200, "image/png", &state.skin_png);
            } else {
                let _ = write_response(&mut stream, 404, "text/plain", b"Not Found");
            }
        }
        ("GET", p) if p.starts_with("/MinecraftCloaks/") => {
            let owner = p
                .trim_start_matches("/MinecraftCloaks/")
                .trim_end_matches(".png");
            if owner.eq_ignore_ascii_case(&state.username)
                && let Some(cape) = &state.cape_png
            {
                let _ = write_response(&mut stream, 200, "image/png", cape);
            } else {
                let _ = write_response(&mut stream, 404, "text/plain", b"Not Found");
            }
        }
        _ => {
            let _ = write_response(&mut stream, 404, "text/plain", b"Not Found");
        }
    }
}

fn handle_profile_by_id(
    stream: &mut TcpStream,
    state: &ServerState,
    raw_id: &str,
    query: Option<&str>,
) {
    let clean_id = normalize_uuid_hex(raw_id.trim_end_matches(".json"));
    if clean_id == state.account_uuid || clean_id == state.offline_uuid {
        let value_b64 = build_textures_payload_b64(state, &clean_id);
        let sig_bytes = state.signing_key.sign(value_b64.as_bytes());
        let signature_b64 = encode_base64(&sig_bytes.to_bytes());
        let profile = json!({
            "id": clean_id,
            "name": state.username,
            "properties": [
                {
                    "name": "textures",
                    "value": value_b64,
                    "signature": signature_b64,
                }
            ],
            "profileActions": [],
        });
        let bytes = serde_json::to_vec(&profile).unwrap_or_default();
        let _ = write_response(stream, 200, "application/json", &bytes);
        return;
    }

    if !is_safe_path_segment(raw_id) {
        let _ = write_response(stream, 400, "text/plain", b"Invalid Profile Id");
        return;
    }
    if !state.proxy_upstream {
        let _ = write_response(stream, 204, "application/json", b"");
        return;
    }
    let url = match query {
        Some(q) if !q.is_empty() => format!("{MOJANG_SESSION_BASE}/{raw_id}?{q}"),
        _ => format!("{MOJANG_SESSION_BASE}/{raw_id}"),
    };
    proxy_json_get(stream, &url);
}

fn handle_profile_by_name(stream: &mut TcpStream, state: &ServerState, raw_name: &str) {
    if raw_name.eq_ignore_ascii_case(&state.username) {
        let doc = json!({
            "id": state.account_uuid,
            "name": state.username,
        });
        let bytes = serde_json::to_vec(&doc).unwrap_or_default();
        let _ = write_response(stream, 200, "application/json", &bytes);
        return;
    }
    if !is_safe_path_segment(raw_name) {
        let _ = write_response(stream, 400, "text/plain", b"Invalid Profile Name");
        return;
    }
    if !state.proxy_upstream {
        let _ = write_response(stream, 204, "application/json", b"");
        return;
    }
    proxy_json_get(stream, &format!("{MOJANG_PROFILE_BY_NAME_BASE}/{raw_name}"));
}

fn proxy_json_get(stream: &mut TcpStream, url: &str) {
    let Ok(client) = http::api_client() else {
        let _ = write_response(stream, 502, "text/plain", b"Upstream Unavailable");
        return;
    };
    match client.get(url).timeout(Duration::from_secs(4)).send() {
        Ok(resp) => {
            let status = resp.status().as_u16();
            let bytes = http::read_limited_bytes(resp, 1024 * 1024, None).unwrap_or_default();
            if status == 204 {
                let _ = write_response(stream, 204, "application/json", b"");
            } else {
                let _ = write_response(stream, status, "application/json", &bytes);
            }
        }
        Err(_) => {
            let _ = write_response(stream, 204, "application/json", b"");
        }
    }
}

fn build_public_keys_json(state: &ServerState) -> Value {
    let mut profile_keys = vec![json!({ "publicKey": state.public_key_spki_b64 })];
    let mut player_cert_keys = Vec::new();
    if let Some(upstream) = load_cached_mojang_public_keys(state) {
        if let Some(arr) = upstream
            .get("profilePropertyKeys")
            .and_then(Value::as_array)
        {
            profile_keys.extend(arr.iter().cloned());
        }
        if let Some(arr) = upstream
            .get("playerCertificateKeys")
            .and_then(Value::as_array)
        {
            player_cert_keys.extend(arr.iter().cloned());
        }
    }

    json!({
        "profilePropertyKeys": profile_keys,
        "playerCertificateKeys": player_cert_keys,
    })
}

fn load_cached_mojang_public_keys(state: &ServerState) -> Option<Value> {
    if !state.proxy_upstream {
        return None;
    }
    if let Ok(guard) = state.mojang_public_keys.read()
        && let Some(cached) = guard.as_ref()
    {
        return cached.clone();
    }
    let fetched = (|| -> Option<Value> {
        let client = http::api_client().ok()?;
        let resp = client
            .get(MOJANG_PUBLIC_KEYS_URL)
            .timeout(Duration::from_secs(2))
            .send()
            .ok()?;
        if !resp.status().is_success() {
            return None;
        }
        let bytes = http::read_limited_bytes(resp, 256 * 1024, None).ok()?;
        serde_json::from_slice(&bytes).ok()
    })();
    if let Ok(mut guard) = state.mojang_public_keys.write() {
        *guard = Some(fetched.clone());
    }
    fetched
}

fn build_textures_payload_b64(state: &ServerState, profile_id: &str) -> String {
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64);
    let mut skin_entry = json!({
        "url": format!("{}/textures/{}", state.origin, state.skin_sha256)
    });
    if state.slim {
        skin_entry["metadata"] = json!({ "model": "slim" });
    }
    let mut textures = json!({
        "SKIN": skin_entry
    });
    if let Some(cape_sha) = &state.cape_sha256 {
        textures["CAPE"] = json!({
            "url": format!("{}/textures/{cape_sha}", state.origin)
        });
    }
    let payload = json!({
        "timestamp": timestamp,
        "profileId": profile_id,
        "profileName": state.username,
        "signatureRequired": true,
        "textures": textures,
    });
    let json_bytes = serde_json::to_vec(&payload).unwrap_or_default();
    encode_base64(&json_bytes)
}

fn discovery_json(origin: &str) -> Value {
    json!({
        "environment": "prod",
        "product": "minecraft",
        "discovery": {
            "product": "minecraft",
            "authentication": {
                "endpoints": {
                    "getPublicKeys": {
                        "uri": format!("{origin}/publickeys")
                    },
                    "loginXbox": {
                        "uri": "https://api.minecraftservices.com/authentication/login_with_xbox"
                    }
                }
            },
            "session": {
                "endpoints": {
                    "getProfileById": {
                        "uri": format!("{origin}/session/minecraft/profile/{{profileId}}")
                    },
                    "verify": {
                        "uri": "https://sessionserver.mojang.com/session/minecraft/hasJoined"
                    },
                    "join": {
                        "uri": "https://sessionserver.mojang.com/session/minecraft/join"
                    }
                }
            },
            "player": {
                "endpoints": {
                    "updatePresence": {
                        "uri": "https://api.minecraftservices.com/presence"
                    },
                    "sendReport": {
                        "uri": "https://api.minecraftservices.com/player/report"
                    },
                    "getAttributes": {
                        "uri": "https://api.minecraftservices.com/player/attributes"
                    },
                    "getFriends": {
                        "uri": "https://api.minecraftservices.com/friends"
                    },
                    "getCertificates": {
                        "uri": "https://api.minecraftservices.com/player/certificates"
                    },
                    "updateAttributes": {
                        "uri": "https://api.minecraftservices.com/player/attributes"
                    },
                    "updateFriends": {
                        "uri": "https://api.minecraftservices.com/friends"
                    },
                    "getBlocklist": {
                        "uri": "https://api.minecraftservices.com/privacy/blocklist"
                    }
                }
            },
            "profiles": {
                "endpoints": {
                    "getManyByName": {
                        "uri": "https://api.mojang.com/profiles/minecraft"
                    },
                    "getByName": {
                        "uri": format!("{origin}/users/profiles/minecraft/{{name}}")
                    },
                    "getTexture": {
                        "validUris": [
                            "https://textures.minecraft.net/texture/{textureId}",
                            "http://textures.minecraft.net/texture/{textureId}",
                            format!("{origin}/textures/{{textureId}}")
                        ]
                    }
                }
            },
            "telemetry": {
                "endpoints": {
                    "sendEvents": {
                        "uri": "https://api.minecraftservices.com/events"
                    }
                }
            },
            "signaling": {
                "endpoints": {
                    "getConfiguration": {
                        "uri": "https://signaling-afd.franchise.minecraft-services.net/api/v1.0/configuration/java"
                    },
                    "connect": {
                        "uri": "{signalingUri}/ws/v1.0/messaging/connect/java"
                    }
                }
            }
        }
    })
}

struct RequestReader<'a> {
    stream: &'a mut TcpStream,
    deadline: Instant,
}

impl Read for RequestReader<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let remaining = self.deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(io::ErrorKind::TimedOut.into());
        }
        self.stream.set_read_timeout(Some(remaining.max(Duration::from_millis(1))))?;
        self.stream.read(buffer)
    }
}

fn read_header_line(reader: &mut impl BufRead, line: &mut String, remaining: &mut usize) -> Result<()> {
    line.clear();
    let count = reader.take(*remaining as u64).read_line(line)?;
    *remaining -= count;
    ensure!(line.ends_with('\n'), "Incomplete or oversized HTTP header");
    Ok(())
}

fn read_http_request_head(stream: impl Read) -> Result<(String, String)> {
    let mut reader = BufReader::new(stream);
    let mut remaining = MAX_HTTP_HEADER_BYTES;
    let mut line = String::new();
    read_header_line(&mut reader, &mut line, &mut remaining)?;
    let mut parts = line.split_whitespace();
    let method = parts.next().context("Missing method")?.to_owned();
    let target = parts.next().context("Missing target")?.to_owned();
    ensure!(
        target.starts_with('/')
            && matches!(parts.next(), Some("HTTP/1.0" | "HTTP/1.1"))
            && parts.next().is_none(),
        "Invalid HTTP request line"
    );

    let mut content_length = None;
    loop {
        read_header_line(&mut reader, &mut line, &mut remaining)?;
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            break;
        }
        let (key, value) = trimmed.split_once(':').context("Invalid HTTP header")?;
        let key = key.trim();
        ensure!(!key.eq_ignore_ascii_case("transfer-encoding"), "Unsupported HTTP transfer encoding");
        if key.eq_ignore_ascii_case("content-length") {
            ensure!(content_length.is_none(), "Duplicate HTTP content length");
            content_length = Some(value.trim().parse::<usize>().context("Invalid HTTP content length")?);
        }
    }
    let content_length = content_length.unwrap_or(0);
    ensure!(content_length <= MAX_HTTP_BODY_BYTES, "HTTP body too large");
    if content_length > 0 {
        let length = content_length as u64;
        ensure!(io::copy(&mut reader.take(length), &mut io::sink())? == length, "Incomplete HTTP body");
    }
    Ok((method, target))
}

fn write_response(stream: &mut TcpStream, status: u16, content_type: &str, body: &[u8]) -> Result<()> {
    let reason = match status {
        200 => "OK",
        204 => "No Content",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        502 => "Bad Gateway",
        _ => "Error",
    };
    let header = format!(
        "HTTP/1.1 {status} {reason}\r\n\
         Content-Type: {content_type}\r\n\
         Content-Length: {}\r\n\
         Connection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(header.as_bytes())?;
    if !body.is_empty() {
        stream.write_all(body)?;
    }
    stream.flush()?;
    Ok(())
}

fn normalize_uuid_hex(raw: &str) -> String {
    raw.trim()
        .chars()
        .filter(char::is_ascii_hexdigit)
        .flat_map(char::to_lowercase)
        .collect()
}

fn is_safe_path_segment(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-' || b == b'.')
}

fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0];
        let b1 = *chunk.get(1).unwrap_or(&0);
        let b2 = *chunk.get(2).unwrap_or(&0);
        let triple = ((b0 as u32) << 16) | ((b1 as u32) << 8) | (b2 as u32);
        out.push(TABLE[((triple >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3f) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((triple >> 6) & 0x3f) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(triple & 0x3f) as usize] as char
        } else {
            '='
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::instances::servers_dat::decode_server_icon;
    use rsa::RsaPublicKey;
    use rsa::pkcs1v15::{Signature as RsaSignature, VerifyingKey};
    use rsa::pkcs8::DecodePublicKey;
    use rsa::signature::Verifier;
    use sha2::{Digest, Sha256};

    #[test]
    fn request_head_requires_complete_http_headers() -> Result<()> {
        let complete = b"GET /discovery HTTP/1.1\r\nHost: localhost\r\n\r\n";
        assert_eq!(
            read_http_request_head(complete.as_slice())?,
            ("GET".to_owned(), "/discovery".to_owned()),
        );
        let incomplete = b"GET /discovery HTTP/1.1\r\nHost: localhost\r\n";
        assert!(read_http_request_head(incomplete.as_slice()).is_err());
        Ok(())
    }

    fn http_get(url: &str) -> Result<(u16, Vec<u8>)> {
        let client = http::direct_test_client(SOCKET_IO_TIMEOUT);
        let resp = client.get(url).send()?;
        let status = resp.status().as_u16();
        let bytes = http::read_limited_bytes(resp, 1024 * 1024, None)?;
        Ok((status, bytes))
    }

    #[test]
    #[ignore = "requires a JDK and a Minecraft Authlib runtime classpath"]
    fn minecraft_authlib_accepts_signed_local_skin_and_cape() -> Result<()> {
        let classpath = std::env::var_os("PRISM_TEST_AUTHLIB_CLASSPATH")
            .context("Set PRISM_TEST_AUTHLIB_CLASSPATH to the Minecraft Authlib runtime classpath")?;
        let game_version = std::env::var("PRISM_TEST_AUTHLIB_GAME_VERSION")
            .unwrap_or_else(|_| "26.3".to_owned());
        let sandbox = tempfile::tempdir()?;
        let source = sandbox.path().join("LocalSkinFixture.java");
        let make_png = |height, color| -> Result<Vec<u8>> {
            let image = image::RgbaImage::from_pixel(64, height, image::Rgba(color));
            let mut buffer = std::io::Cursor::new(Vec::new());
            image.write_to(&mut buffer, image::ImageFormat::Png)?;
            Ok(buffer.into_inner())
        };
        let skin_png = make_png(64, [100, 120, 140, 255])?;
        let cape_png = make_png(32, [15, 25, 35, 255])?;
        let skin = LaunchSkin {
            skin_sha256: format!("{:x}", Sha256::digest(&skin_png)),
            skin_png,
            slim: true,
            cape_sha256: Some(format!("{:x}", Sha256::digest(&cape_png))),
            cape_png: Some(cape_png),
        };
        let server = LocalSkinServer::start_offline_only(
            "FixturePlayer", "93a49099225d40209bca46ea6c095e18", &skin,
        )?;
        std::fs::write(&source, r#"
import com.mojang.authlib.SignatureState;
import com.mojang.authlib.services.MinecraftServicesDiscoveryService;
import java.net.Proxy;
import java.net.URI;
import java.util.UUID;
import javax.imageio.ImageIO;

class LocalSkinFixture {
    private static MinecraftServicesDiscoveryService discovery(String version) throws Exception {
        var service = MinecraftServicesDiscoveryService.class;
        try {
            return service.cast(service.getMethod("create", Proxy.class, String.class)
                .invoke(null, Proxy.NO_PROXY, version));
        } catch (NoSuchMethodException olderVersion) {
            return service.cast(service.getMethod("create", Proxy.class)
                .invoke(null, Proxy.NO_PROXY));
        }
    }

    public static void main(String[] args) {
        try {
            var service = discovery(args[0]).createMinecraftSessionService();
            var response = service.fetchProfile(UUID.fromString("93a49099-225d-4020-9bca-46ea6c095e18"), true);
            var textures = service.getTextures(response.profile());
            if (textures.signatureState() != SignatureState.SIGNED) throw new AssertionError(textures);
            if (!"slim".equals(textures.skin().getMetadata("model"))) throw new AssertionError(textures);
            var skin = ImageIO.read(URI.create(textures.skin().getUrl()).toURL());
            var cape = ImageIO.read(URI.create(textures.cape().getUrl()).toURL());
            if (skin.getHeight() != 64 || cape.getHeight() != 32) throw new AssertionError("Bad texture sizes");
        } catch (Throwable failure) {
            failure.printStackTrace();
            System.exit(1);
        }
        System.exit(0);
    }
}
"#)?;
        let output = std::process::Command::new("java")
            .current_dir(sandbox.path())
            .arg(format!("-Dminecraft.api.discovery.host={}", server.discovery_url()))
            .arg("--class-path").arg(classpath).arg(source).arg(game_version)
            .output().context("Run the Authlib Java fixture")?;
        ensure!(output.status.success(), "Authlib fixture failed: {}", String::from_utf8_lossy(&output.stderr));
        Ok(())
    }

    #[test]
    fn pure_rust_rsa_signs_profile_and_serves_discovery_keys_and_textures() -> Result<()> {
        let png = vec![137u8, 80, 78, 71, 13, 10, 26, 10, 1, 2, 3];
        let cape = vec![137u8, 80, 78, 71, 13, 10, 26, 10, 9, 8, 7];
        let skin = LaunchSkin {
            skin_png: png.clone(),
            skin_sha256: format!("{:x}", Sha256::digest(&png)),
            slim: true,
            cape_png: Some(cape.clone()),
            cape_sha256: Some(format!("{:x}", Sha256::digest(&cape))),
        };
        let account_uuid = "93a49099225d40209bca46ea6c095e18";
        let server = LocalSkinServer::start_offline_only("Dragons_V", account_uuid, &skin)?;

        let (st, disc_bytes) = http_get(&server.discovery_url())?;
        assert_eq!(st, 200);
        let disc: Value = serde_json::from_slice(&disc_bytes)?;
        let valid_uris = disc["discovery"]["profiles"]["endpoints"]["getTexture"]["validUris"]
            .as_array()
            .context("validUris")?;
        assert!(
            valid_uris
                .iter()
                .any(|v| v.as_str() == Some(&format!("{}/textures/{{textureId}}", server.origin())))
        );
        assert_eq!(
            disc["discovery"]["profiles"]["endpoints"]["getByName"]["uri"].as_str(),
            Some(format!("{}/users/profiles/minecraft/{{name}}", server.origin()).as_str())
        );

        let (st, keys_bytes) = http_get(&format!("{}/publickeys", server.origin()))?;
        assert_eq!(st, 200);
        let keys: Value = serde_json::from_slice(&keys_bytes)?;
        let spki_b64 = keys["profilePropertyKeys"][0]["publicKey"]
            .as_str()
            .context("spki public key")?;
        let spki_der = decode_server_icon(spki_b64).context("decode spki base64")?;
        let pub_key = RsaPublicKey::from_public_key_der(&spki_der)?;
        let verifying_key = VerifyingKey::<Sha1>::new(pub_key);

        // Both stored account UUID and offline v3 UUID return valid SHA1withRSA-signed properties
        let offline_uuid = auth::offline_session("Dragons_V").uuid;
        for q_uuid in [account_uuid, offline_uuid.as_str()] {
            let (st, prof_bytes) = http_get(&format!(
                "{}/session/minecraft/profile/{q_uuid}?unsigned=false",
                server.origin()
            ))?;
            assert_eq!(st, 200);
            let prof: Value = serde_json::from_slice(&prof_bytes)?;
            assert_eq!(prof["name"].as_str(), Some("Dragons_V"));
            let val_b64 = prof["properties"][0]["value"]
                .as_str()
                .context("value b64")?;
            let sig_b64 = prof["properties"][0]["signature"]
                .as_str()
                .context("signature b64")?;

            let sig_raw = decode_server_icon(sig_b64).context("decode signature")?;
            let sig = RsaSignature::try_from(sig_raw.as_slice())?;
            verifying_key.verify(val_b64.as_bytes(), &sig)?;

            let decoded: Value =
                serde_json::from_slice(&decode_server_icon(val_b64).context("decode payload")?)?;
            assert_eq!(
                decoded["textures"]["SKIN"]["url"].as_str(),
                Some(server.skin_url().as_str())
            );
            assert_eq!(
                decoded["textures"]["SKIN"]["metadata"]["model"].as_str(),
                Some("slim")
            );
            assert_eq!(
                decoded["textures"]["CAPE"]["url"].as_str(),
                server.cape_url().as_deref()
            );
        }

        let (st, by_name_bytes) = http_get(&format!(
            "{}/users/profiles/minecraft/dragons_v",
            server.origin()
        ))?;
        assert_eq!(st, 200);
        let by_name: Value = serde_json::from_slice(&by_name_bytes)?;
        assert_eq!(by_name["id"].as_str(), Some(account_uuid));

        let (st, got_skin) = http_get(&server.skin_url())?;
        assert_eq!(st, 200);
        assert_eq!(got_skin, png);

        let cape_url = server.cape_url().context("cape url")?;
        let (st, got_cape) = http_get(&cape_url)?;
        assert_eq!(st, 200);
        assert_eq!(got_cape, cape);
        Ok(())
    }
}
