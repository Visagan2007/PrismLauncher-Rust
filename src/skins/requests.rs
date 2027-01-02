use std::fs;
use std::io::Write;
use std::path::Path;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};

use anyhow::{Context, Result, bail, ensure};
use reqwest::Url;
use reqwest::blocking::Client;
use serde::Deserialize;
use tempfile::NamedTempFile;
use uuid::Uuid;

use super::model::{
    MAX_CAPE_BYTES, MAX_SKIN_BYTES, SkinArmModel, decode_cape_bytes, decode_skin_bytes,
    sanitize_skin_stem,
};
use crate::instances::servers_dat::decode_server_icon;
use crate::system::http::{
    self, DownloadJobOptions, TransferError, api_client, asset_client, read_limited_bytes,
};
use crate::system::progress::{TaskProgress, TaskStepHandle};

const MAX_PROFILE_BYTES: u64 = 2 * 1024 * 1024;

pub const SKIN_URL_STEVE: &str =
    "https://textures.minecraft.net/texture/1a4af718455d4aab528e7a61f86fa25e6a369d1768dcb13f7df319a713eb810b";
pub const SKIN_URL_ALEX: &str =
    "https://textures.minecraft.net/texture/83cee5ca6afcdb171285aa00e8049c297b2dbeba0efb8ff970a5677a1b644032";

const MOJANG_SESSION_URL: &str = "https://sessionserver.mojang.com/session/minecraft/profile/";
fn mc_lookup_url() -> String {
    format!(
        "{}/lookup/name/",
        crate::build_config::endpoints::minecraft_profile_url().trim_end_matches('/')
    )
}
fn mc_skins_url() -> String {
    format!(
        "{}/skins",
        crate::build_config::endpoints::minecraft_profile_url().trim_end_matches('/')
    )
}

fn mc_skin_active_url() -> String {
    format!(
        "{}/skins/active",
        crate::build_config::endpoints::minecraft_profile_url().trim_end_matches('/')
    )
}

fn mc_cape_active_url() -> String {
    format!(
        "{}/capes/active",
        crate::build_config::endpoints::minecraft_profile_url().trim_end_matches('/')
    )
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MojangSkinProfile {
    pub id: String,
    pub name: String,
    pub skin_url: String,
    pub model: SkinArmModel,
    pub cape_url: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MsaCapeInfo {
    pub id: String,
    pub url: String,
    pub alias: String,
    pub active: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MsaMinecraftProfile {
    pub id: String,
    pub name: String,
    pub skin_id: String,
    pub skin_url: String,
    pub skin_variant: SkinArmModel,
    pub current_cape: String,
    pub capes: Vec<MsaCapeInfo>,
}

#[derive(Clone, Debug)]
pub struct DownloadedUserSkin {
    pub profile: MojangSkinProfile,
    pub skin_png: Vec<u8>,
    pub cape_id: Option<String>,
}

/// Computes the default Mojang Steve vs Alex model from a player UUID's Java hashCode parity.
pub fn is_default_model_steve(uuid: &str) -> bool {
    let clean: String = uuid.chars().filter(|&c| c != '-').collect();
    if clean.len() != 32 {
        return true;
    }
    let Ok(id) = Uuid::try_parse(&clean) else {
        return true;
    };
    let (most, least) = id.as_u64_pair();
    let xored = most ^ least;
    (((xored >> 32) as u32) ^ (xored as u32)).is_multiple_of(2)
}

pub fn normalize_minecraft_texture_url(url: &str) -> String {
    url.trim()
        .replacen("http://textures.minecraft.net", "https://textures.minecraft.net", 1)
}

pub fn validate_skin_download_url(raw: &str) -> Result<Url> {
    let url = Url::parse(raw.trim()).context("Invalid skin URL")?;
    ensure!(
        matches!(url.scheme(), "https" | "http") && url.host_str().is_some(),
        "Invalid skin URL"
    );
    Ok(url)
}

#[derive(Deserialize)]
struct MojangNameLookup {
    id: String,
}

#[derive(Deserialize)]
struct MojangSessionResponse {
    id: String,
    name: String,
    #[serde(default)]
    properties: Vec<SessionProperty>,
}

#[derive(Deserialize)]
struct SessionProperty {
    name: String,
    value: String,
}

#[derive(Deserialize)]
struct TexturePayload {
    #[serde(default)]
    textures: std::collections::BTreeMap<String, TextureObject>,
}

#[derive(Deserialize)]
struct TextureObject {
    url: String,
    #[serde(default)]
    metadata: Option<TextureMetadata>,
}

#[derive(Deserialize)]
struct TextureMetadata {
    #[serde(default)]
    model: Option<String>,
}

fn parse_session_textures(bytes: &[u8]) -> Result<(MojangSessionResponse, Option<TexturePayload>)> {
    let resp: MojangSessionResponse =
        serde_json::from_slice(bytes).context("Parse Mojang player profile")?;
    ensure!(!resp.id.trim().is_empty(), "Minecraft profile ID is empty");

    let Some(encoded) = resp
        .properties
        .iter()
        .find(|prop| prop.name == "textures" && !prop.value.is_empty())
        .map(|prop| prop.value.as_str()) else {
            return Ok((resp, None));
        };
    let payload_bytes =
        decode_server_icon(encoded).context("Decode Base64 Mojang textures payload")?;
    let payload: TexturePayload =
        serde_json::from_slice(&payload_bytes).context("Parse decoded Mojang textures JSON")?;
    Ok((resp, Some(payload)))
}

/// Parses a Mojang session server profile JSON response into skin URL, arm variant, and cape URL.
pub fn parse_mojang_session_profile(bytes: &[u8]) -> Result<MojangSkinProfile> {
    let (resp, textures) = parse_session_textures(bytes)?;
    let payload = textures.context("Mojang profile contains no textures property")?;
    let default_steve = is_default_model_steve(&resp.id);
    let mut model = if default_steve {
        SkinArmModel::Classic
    } else {
        SkinArmModel::Slim
    };
    let mut skin_url = if default_steve {
        SKIN_URL_STEVE.to_owned()
    } else {
        SKIN_URL_ALEX.to_owned()
    };
    let mut cape_url = None;

    if let Some(skin) = payload.textures.get("SKIN") {
        let normalized = normalize_minecraft_texture_url(&skin.url);
        if !normalized.is_empty() {
            skin_url = normalized;
        }
        if let Some(meta) = &skin.metadata
            && let Some(raw_model) = &meta.model
        {
            model = SkinArmModel::from_api_str(raw_model);
        }
    }
    if let Some(cape) = payload.textures.get("CAPE") {
        let normalized = normalize_minecraft_texture_url(&cape.url);
        if !normalized.is_empty() {
            cape_url = Some(normalized);
        }
    }

    Ok(MojangSkinProfile {
        id: resp.id,
        name: resp.name,
        skin_url,
        model,
        cape_url,
    })
}

pub fn parse_minecraft_profile_msa(bytes: &[u8]) -> Result<MsaMinecraftProfile> {
    let root: serde_json::Value =
        serde_json::from_slice(bytes).context("Parse Minecraft Services profile JSON")?;
    let id = root["id"]
        .as_str()
        .filter(|s| !s.is_empty())
        .context("Minecraft profile id is missing")?
        .to_owned();
    let name = root["name"]
        .as_str()
        .filter(|s| !s.is_empty())
        .context("Minecraft profile name is missing")?
        .to_owned();

    let mut skin_id = String::new();
    let mut skin_url = String::new();
    let mut skin_variant = SkinArmModel::Classic;
    if let Some(skins) = root["skins"].as_array() {
        for skin in skins {
            if skin["state"].as_str() == Some("ACTIVE")
                && let Some(url) = skin["url"].as_str()
            {
                skin_id = skin["id"].as_str().unwrap_or_default().to_owned();
                skin_url = normalize_minecraft_texture_url(url);
                skin_variant =
                    SkinArmModel::from_api_str(skin["variant"].as_str().unwrap_or("CLASSIC"));
                break;
            }
        }
    }

    let mut current_cape = String::new();
    let mut capes = Vec::new();
    if let Some(raw_capes) = root["capes"].as_array() {
        for cape in raw_capes {
            let Some(cid) = cape["id"].as_str().filter(|s| !s.is_empty()) else {
                continue;
            };
            let Some(state) = cape["state"].as_str() else {
                continue;
            };
            let Some(url) = cape["url"].as_str() else {
                continue;
            };
            let alias = cape["alias"].as_str().unwrap_or(cid);
            let active = state == "ACTIVE";
            if active {
                current_cape = cid.to_owned();
            }
            capes.push(MsaCapeInfo {
                id: cid.to_owned(),
                url: normalize_minecraft_texture_url(url),
                alias: alias.to_owned(),
                active,
            });
        }
    }

    Ok(MsaMinecraftProfile {
        id,
        name,
        skin_id,
        skin_url,
        skin_variant,
        current_cape,
        capes,
    })
}

pub fn download_skin_from_url_with_progress(
    raw_url: &str,
    progress: Option<&Arc<TaskProgress>>,
) -> Result<(Vec<u8>, String, String)> {
    let api = asset_client()?;
    download_skin_from_url_with_client_and_progress(&api, raw_url, progress)
}

fn stream_texture_bytes_with_step(
    client: &Client,
    url: &Url,
    max_bytes: u64,
    step: Option<&TaskStepHandle>,
    cancelled: &AtomicBool,
) -> std::result::Result<Vec<u8>, TransferError> {
    let is_cancelled =
        || cancelled.load(Ordering::Relaxed) || step.is_some_and(|s| s.is_cancelled());
    if is_cancelled() {
        return Err(TransferError::cancelled(Some(url)));
    }
    let response = client.get(url.clone()).send().map_err(|err| {
        if is_cancelled() {
            TransferError::cancelled(Some(url))
        } else {
            TransferError::from_reqwest(Some(url), err)
        }
    })?;
    if is_cancelled() {
        return Err(TransferError::cancelled(Some(url)));
    }
    let status = response.status();
    if !status.is_success() {
        let retry_after = (status.as_u16() == 429)
            .then(|| {
                response
                    .headers()
                    .get(reqwest::header::RETRY_AFTER)
                    .and_then(|v| v.to_str().ok())
                    .and_then(http::parse_retry_after)
            })
            .flatten();
        return Err(TransferError::from_http_status(
            Some(url),
            status,
            retry_after,
        ));
    }
    let mut buf = Vec::new();
    http::stream_to_writer(
        response,
        &mut buf,
        max_bytes,
        None,
        None,
        Some(cancelled),
        step,
    )
    .map_err(|err| {
        if is_cancelled() {
            TransferError::cancelled(Some(url))
        } else {
            TransferError::from_anyhow(Some(url), err)
        }
    })?;
    if is_cancelled() {
        return Err(TransferError::cancelled(Some(url)));
    }
    Ok(buf)
}

fn send_checked_get(
    client: &Client,
    url: &str,
    send_ctx: &str,
    status_ctx: &str,
    check_cancelled: &impl Fn() -> Result<()>,
) -> Result<reqwest::blocking::Response> {
    check_cancelled()?;
    let resp = match client.get(url).send() {
        Ok(resp) => resp,
        Err(err) => {
            check_cancelled()?;
            return Err(err).with_context(|| send_ctx.to_owned());
        }
    };
    check_cancelled()?;
    ensure!(resp.status().is_success(), "{status_ctx} ({})", resp.status());
    Ok(resp)
}

fn send_checked_status(
    builder: reqwest::blocking::RequestBuilder,
    send_ctx: &str,
    fail_prefix: &str,
    cancelled: &AtomicBool,
    cancel_msg: &str,
) -> Result<()> {
    let check_cancelled = || {
        ensure!(!cancelled.load(Ordering::Relaxed), "{cancel_msg}");
        Ok(())
    };
    check_cancelled()?;
    let resp = match builder.send() {
        Ok(resp) => resp,
        Err(err) => {
            check_cancelled()?;
            return Err(err).context(send_ctx.to_owned());
        }
    };
    check_cancelled()?;
    let status = resp.status();
    resp.error_for_status_ref().with_context(|| format!("{fail_prefix} ({status})"))?;
    ensure!(status.is_success(), "{fail_prefix} ({status})");
    Ok(())
}

pub(crate) fn download_skin_from_url_with_client_and_progress(
    client: &Client,
    raw_url: &str,
    progress: Option<&Arc<TaskProgress>>,
) -> Result<(Vec<u8>, String, String)> {
    ensure!(
        !progress.is_some_and(|p| p.is_cancelled()),
        "Download skin cancelled"
    );
    let url = validate_skin_download_url(raw_url)?;
    let normalized_url = normalize_minecraft_texture_url(url.as_str());
    let fetch_url = Url::parse(&normalized_url).context("Invalid skin URL")?;
    let bytes_slot: Mutex<Vec<u8>> = Mutex::new(Vec::new());
    let fallback_cancel = AtomicBool::new(false);
    let cancel_flag = progress.map_or(&fallback_cancel, |p| p.cancelled_flag());
    let options = DownloadJobOptions {
        workers: 1,
        ..DownloadJobOptions::new("Download skin", false)
    };
    http::run_download_job(
        std::slice::from_ref(&fetch_url),
        options,
        progress,
        cancel_flag,
        |u| Some(u.clone()),
        |u, step, worker_cancel| {
            let buf = stream_texture_bytes_with_step(
                client,
                u,
                MAX_SKIN_BYTES,
                Some(step),
                worker_cancel,
            )?;
            *bytes_slot.lock().unwrap_or_else(|e| e.into_inner()) = buf;
            Ok(())
        },
    )
    .with_context(|| format!("Unable to download skin from {normalized_url}"))?;

    let bytes = bytes_slot.into_inner().unwrap_or_else(|e| e.into_inner());
    let _ = decode_skin_bytes(&bytes)?;
    let stem = url
        .path_segments()
        .and_then(|mut segments| segments.next_back())
        .and_then(|s| (!s.is_empty()).then_some(s))
        .and_then(|s| sanitize_skin_stem(s).ok())
        .unwrap_or_else(|| "skin".to_owned());
    Ok((bytes, stem, normalized_url))
}

pub fn lookup_player_skin_with_progress(
    username: &str,
    capes_dir: Option<&Path>,
    progress: Option<&Arc<TaskProgress>>,
) -> Result<DownloadedUserSkin> {
    let api = api_client()?;
    let assets = asset_client()?;
    lookup_player_skin_with_clients_and_progress(
        &api,
        &assets,
        &mc_lookup_url(),
        MOJANG_SESSION_URL,
        username,
        capes_dir,
        progress,
    )
}

pub(crate) fn legacy_player_texture(username: &str, cape: bool) -> Result<Option<(Vec<u8>, SkinArmModel)>> {
    ensure!(
        !username.is_empty() && username.len() <= 24
            && username.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'_'),
        "Invalid legacy Minecraft player name"
    );
    let client = http::client_builder(std::time::Duration::from_secs(12))?
        .redirect(reqwest::redirect::Policy::none())
        .build()?;
    let lookup_url = format!("https://api.minecraftservices.com/minecraft/profile/lookup/name/{username}");
    let response = client.get(lookup_url).send()?;
    if matches!(response.status().as_u16(), 204 | 404) {
        return Ok(None);
    }
    let lookup: MojangNameLookup = serde_json::from_slice(
        &read_limited_bytes(response.error_for_status()?, MAX_PROFILE_BYTES, None)?,
    )?;
    ensure!(lookup.id.len() == 32 && lookup.id.bytes().all(|byte| byte.is_ascii_hexdigit()), "Invalid legacy profile ID");
    let response = client.get(format!("{MOJANG_SESSION_URL}{}", lookup.id)).send()?.error_for_status()?;
    let (profile, textures) = parse_session_textures(&read_limited_bytes(response, MAX_PROFILE_BYTES, None)?)?;
    ensure!(profile.id.eq_ignore_ascii_case(&lookup.id), "Legacy texture profile ID mismatch");
    let texture = textures.as_ref().and_then(|payload| payload.textures.get(if cape { "CAPE" } else { "SKIN" }));
    let Some(texture) = texture else { return Ok(None) };
    let url = Url::parse(&normalize_minecraft_texture_url(&texture.url))?;
    ensure!(
        url.scheme() == "https" && url.host_str() == Some("textures.minecraft.net")
            && url.port_or_known_default() == Some(443) && url.username().is_empty()
            && url.password().is_none() && url.path().starts_with("/texture/")
            && url.query().is_none() && url.fragment().is_none(),
        "Unexpected legacy texture origin"
    );
    let limit = if cape { MAX_CAPE_BYTES } else { MAX_SKIN_BYTES };
    let bytes = read_limited_bytes(client.get(url).send()?.error_for_status()?, limit, None)?;
    if cape {
        decode_cape_bytes(&bytes)?;
    }
    let model = texture.metadata.as_ref().and_then(|metadata| metadata.model.as_deref())
        .map_or(SkinArmModel::Classic, SkinArmModel::from_api_str);
    Ok(Some((bytes, model)))
}

pub(crate) fn lookup_player_skin_with_clients_and_progress(
    api: &Client,
    assets: &Client,
    lookup_base: &str,
    session_base: &str,
    username: &str,
    capes_dir: Option<&Path>,
    progress: Option<&Arc<TaskProgress>>,
) -> Result<DownloadedUserSkin> {
    let fallback_cancel = AtomicBool::new(false);
    let cancel_flag = progress.map_or(&fallback_cancel, |p| p.cancelled_flag());
    let check_cancelled = || -> Result<()> {
        ensure!(
            !cancel_flag.load(Ordering::Relaxed) && !progress.is_some_and(|p| p.is_cancelled()),
            "Download user skin cancelled"
        );
        Ok(())
    };
    check_cancelled()?;

    let trimmed = username.trim();
    ensure!(!trimmed.is_empty(), "Enter a Minecraft username first");
    ensure!(
        trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'!'))
            && trimmed.len() <= 24,
        "Invalid Minecraft username: {trimmed}"
    );

    if let Some(p) = progress {
        p.set_multi_step(true);
        p.set_status(format!("Downloading skin for {trimmed}..."));
        p.set_progress(0, Some(3));
        p.set_details("0 out of 3 complete");
    }

    let lookup_url = format!("{}{}", lookup_base, trimmed);
    let step1 = progress.map(|p| p.begin_step(format!("Looking up UUID for {trimmed}...")));
    let uuid_resp = send_checked_get(
        api,
        &lookup_url,
        &format!("Look up UUID for '{trimmed}'"),
        &format!("Unable to find Minecraft user '{trimmed}'"),
        &check_cancelled,
    )?;
    let uuid_bytes = match read_limited_bytes(uuid_resp, MAX_PROFILE_BYTES, Some(cancel_flag)) {
        Ok(bytes) => bytes,
        Err(err) => {
            check_cancelled()?;
            return Err(err);
        }
    };
    check_cancelled()?;
    let lookup: MojangNameLookup =
        serde_json::from_slice(&uuid_bytes).context("Parse Mojang user UUID response")?;
    ensure!(
        !lookup.id.trim().is_empty(),
        "Minecraft user '{trimmed}' has an empty UUID"
    );
    if let Some(s) = step1 {
        s.finish_ok();
    }
    if let Some(p) = progress {
        p.set_progress(1, Some(3));
        p.set_details("1 out of 3 complete");
    }

    let session_url = format!("{}{}", session_base, lookup.id.trim());
    let step2 = progress.map(|p| p.begin_step(format!("Fetching profile for {trimmed}...")));
    let profile_resp = send_checked_get(
        api,
        &session_url,
        &format!("Fetch profile for '{trimmed}'"),
        &format!("Failed to fetch profile for '{trimmed}'"),
        &check_cancelled,
    )?;
    let profile_bytes = match read_limited_bytes(profile_resp, MAX_PROFILE_BYTES, Some(cancel_flag))
    {
        Ok(bytes) => bytes,
        Err(err) => {
            check_cancelled()?;
            return Err(err);
        }
    };
    check_cancelled()?;
    let profile = parse_mojang_session_profile(&profile_bytes)?;
    let cape_download = profile.cape_url.as_deref().zip(capes_dir);
    let total_steps = if cape_download.is_some() { 4 } else { 3 };
    if let Some(s) = step2 {
        s.finish_ok();
    }
    if let Some(p) = progress {
        p.set_progress(2, Some(total_steps));
        p.set_details(format!("2 out of {total_steps} complete"));
    }

    let step3 = progress.map(|p| p.begin_step(format!("Downloading skin for {trimmed}...")));
    let skin_resp = send_checked_get(
        assets,
        &profile.skin_url,
        &format!("Download skin for '{trimmed}'"),
        &format!("Failed to download skin for '{trimmed}'"),
        &check_cancelled,
    )?;
    let mut skin_png = Vec::new();
    if let Err(err) = http::stream_to_writer(
        skin_resp,
        &mut skin_png,
        MAX_SKIN_BYTES,
        None,
        None,
        Some(cancel_flag),
        step3.as_ref(),
    ) {
        check_cancelled()?;
        return Err(err);
    }
    check_cancelled()?;
    let _ = decode_skin_bytes(&skin_png)?;
    if let Some(s) = step3 {
        s.finish_ok();
    }
    if let Some(p) = progress {
        p.set_progress(3, Some(total_steps));
        p.set_details(format!("3 out of {total_steps} complete"));
    }

    let mut cape_id = None;
    if let Some((cape_url, dir)) = cape_download {
        let step4 = progress.map(|p| p.begin_step("Downloading cape...".to_owned()));
        check_cancelled()?;
        match fetch_cape_bytes_with_step(assets, cape_url, step4.as_ref(), cancel_flag) {
            Ok((bytes, _, _)) => {
                if let Err(err) = check_cancelled() {
                    if let Some(s) = step4 {
                        s.finish_err();
                    }
                    return Err(err);
                }
                let cid = cape_url
                    .rsplit('/')
                    .next()
                    .and_then(|seg| sanitize_skin_stem(seg).ok())
                    .filter(|seg| !seg.is_empty())
                    .unwrap_or_else(|| format!("cape-{}", profile.id));
                let target = dir.join(format!("{cid}.png"));
                if target.is_file() || write_atomic_bytes(&target, &bytes).is_ok() {
                    cape_id = Some(cid);
                }
                if let Some(s) = step4 {
                    s.finish_ok();
                }
            }
            Err(err) if err.is_cancelled || cancel_flag.load(Ordering::Relaxed) => {
                if let Some(s) = step4 {
                    s.finish_err();
                }
                bail!("Download user skin cancelled");
            }
            Err(_) => {
                if let Some(s) = step4 {
                    s.finish_err();
                }
            }
        }
        if let Some(p) = progress {
            p.set_progress(4, Some(4));
            p.set_details("4 out of 4 complete");
        }
    }

    Ok(DownloadedUserSkin {
        profile,
        skin_png,
        cape_id,
    })
}

pub fn build_skin_upload_multipart(
    boundary: &str,
    png_bytes: &[u8],
    model: SkinArmModel,
) -> Vec<u8> {
    let mut body = Vec::with_capacity(png_bytes.len() + 256);
    body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
    body.extend_from_slice(
        b"Content-Disposition: form-data; name=\"file\"; filename=\"skin.png\"\r\n",
    );
    body.extend_from_slice(b"Content-Type: image/png\r\n\r\n");
    body.extend_from_slice(png_bytes);
    body.extend_from_slice(b"\r\n");
    body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
    body.extend_from_slice(b"Content-Disposition: form-data; name=\"variant\"\r\n\r\n");
    body.extend_from_slice(model.as_api_str().as_bytes());
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    body
}

pub fn delete_active_skin_with_cancel(access_token: &str, cancelled: &AtomicBool) -> Result<()> {
    ensure!(!cancelled.load(Ordering::Relaxed), "Skin delete cancelled");
    let client = api_client()?;
    let url = mc_skin_active_url();
    delete_active_skin_with_url_and_cancel(&client, &url, access_token, cancelled)
}

pub(crate) fn delete_active_skin_with_url_and_cancel(
    client: &Client,
    url: &str,
    access_token: &str,
    cancelled: &AtomicBool,
) -> Result<()> {
    send_checked_status(
        client.delete(url).bearer_auth(access_token),
        "Delete active Minecraft skin",
        "Failed to delete active skin",
        cancelled,
        "Skin delete cancelled",
    )
}

pub fn upload_skin_with_cancel(
    access_token: &str,
    png_bytes: &[u8],
    model: SkinArmModel,
    cancelled: &AtomicBool,
) -> Result<()> {
    ensure!(!cancelled.load(Ordering::Relaxed), "Skin upload cancelled");
    let client = api_client()?;
    let url = mc_skins_url();
    upload_skin_with_url_and_cancel(&client, &url, access_token, png_bytes, model, cancelled)
}

pub(crate) fn upload_skin_with_url_and_cancel(
    client: &Client,
    url: &str,
    access_token: &str,
    png_bytes: &[u8],
    model: SkinArmModel,
    cancelled: &AtomicBool,
) -> Result<()> {
    ensure!(!cancelled.load(Ordering::Relaxed), "Skin upload cancelled");
    decode_skin_bytes(png_bytes)?;
    let boundary = format!("----PrismRustBoundary{}", Uuid::new_v4().simple());
    let body = build_skin_upload_multipart(&boundary, png_bytes, model);
    send_checked_status(
        client
            .post(url)
            .bearer_auth(access_token)
            .header(
                reqwest::header::CONTENT_TYPE,
                format!("multipart/form-data; boundary={boundary}"),
            )
            .body(body),
        "Upload Minecraft skin",
        "Failed to upload skin",
        cancelled,
        "Skin upload cancelled",
    )
}

pub fn change_active_cape_with_cancel(
    access_token: &str,
    cape_id: &str,
    cancelled: &AtomicBool,
) -> Result<()> {
    ensure!(!cancelled.load(Ordering::Relaxed), "Cape update cancelled");
    let client = api_client()?;
    let url = mc_cape_active_url();
    change_active_cape_with_url_and_cancel(&client, &url, access_token, cape_id, cancelled)
}

fn write_atomic_bytes(dest: &Path, bytes: &[u8]) -> Result<()> {
    if let Some(parent) = dest.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .with_context(|| format!("Create capes folder {}", parent.display()))?;
    }
    let parent = dest
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let mut temp = NamedTempFile::new_in(parent)?;
    temp.write_all(bytes)?;
    temp.as_file().flush()?;
    temp.persist(dest).map_err(|err| err.error)?;
    Ok(())
}

fn fetch_cape_bytes_with_step(
    client: &Client,
    url: &str,
    step: Option<&TaskStepHandle>,
    cancelled: &AtomicBool,
) -> std::result::Result<(Vec<u8>, image::RgbaImage, Url), TransferError> {
    if cancelled.load(Ordering::Relaxed) || step.is_some_and(|s| s.is_cancelled()) {
        return Err(TransferError::cancelled(None));
    }
    let normalized = normalize_minecraft_texture_url(url);
    if normalized.trim().is_empty() {
        return Err(TransferError::new(None, "Missing cape texture URL"));
    }
    let parsed = Url::parse(normalized.trim())
        .map_err(|err| TransferError::new(None, format!("Invalid cape URL: {err}")))?;
    if !matches!(parsed.scheme(), "https" | "http") || parsed.host_str().is_none() {
        return Err(TransferError::new(Some(&parsed), "Invalid cape URL"));
    }
    let bytes = stream_texture_bytes_with_step(client, &parsed, MAX_CAPE_BYTES, step, cancelled)?;
    let decoded = decode_cape_bytes(&bytes)
        .map_err(|err| TransferError::from_anyhow(Some(&parsed), err))?;
    Ok((bytes, decoded, parsed))
}

pub(crate) fn download_cape_to_path_with_step(
    client: &Client,
    url: &str,
    dest: &Path,
    step: Option<&TaskStepHandle>,
    cancelled: &AtomicBool,
) -> std::result::Result<image::RgbaImage, TransferError> {
    let (bytes, decoded, parsed) = fetch_cape_bytes_with_step(client, url, step, cancelled)?;
    if cancelled.load(Ordering::Relaxed) || step.is_some_and(|s| s.is_cancelled()) {
        return Err(TransferError::cancelled(Some(&parsed)));
    }
    write_atomic_bytes(dest, &bytes)
        .with_context(|| format!("Save cape PNG {}", dest.display()))
        .map_err(|err| TransferError::from_anyhow(Some(&parsed), err))?;
    Ok(decoded)
}

pub(crate) fn change_active_cape_with_url_and_cancel(
    client: &Client,
    url: &str,
    access_token: &str,
    cape_id: &str,
    cancelled: &AtomicBool,
) -> Result<()> {
    ensure!(!cancelled.load(Ordering::Relaxed), "Cape update cancelled");
    let builder = if cape_id.trim().is_empty() {
        client.delete(url)
    } else {
        client
            .put(url)
            .json(&serde_json::json!({ "capeId": cape_id.trim() }))
    };
    send_checked_status(
        builder.bearer_auth(access_token),
        "Update active Minecraft cape",
        "Failed to change active cape",
        cancelled,
        "Cape update cancelled",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skin_model_defaults_to_steve_for_non_ascii_id() {
        assert!(is_default_model_steve("123456789abcdef界123456789abcde"));
        assert!(is_default_model_steve("00000000-0000-0000-0000-000000000000"));
        assert!(!is_default_model_steve("00000000000000000000000000000001"));
    }

    fn encode_b64(input: &[u8]) -> String {
        const TABLE: &[u8; 64] =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = String::new();
        for chunk in input.chunks(3) {
            let b0 = chunk[0];
            let b1 = *chunk.get(1).unwrap_or(&0);
            let b2 = *chunk.get(2).unwrap_or(&0);
            let n = ((b0 as u32) << 16) | ((b1 as u32) << 8) | (b2 as u32);
            out.push(TABLE[((n >> 18) & 63) as usize] as char);
            out.push(TABLE[((n >> 12) & 63) as usize] as char);
            out.push(if chunk.len() > 1 {
                TABLE[((n >> 6) & 63) as usize] as char
            } else {
                '='
            });
            out.push(if chunk.len() > 2 {
                TABLE[(n & 63) as usize] as char
            } else {
                '='
            });
        }
        out
    }

    #[test]
    fn parses_mojang_session_textures_and_upgrades_http_urls() -> Result<()> {
        let payload = serde_json::json!({
            "timestamp": 1,
            "profileId": "069a79f444e94726a5befca90e38aaf5",
            "profileName": "Notch",
            "textures": {
                "SKIN": {
                    "url": "http://textures.minecraft.net/texture/abc123",
                    "metadata": { "model": "slim" }
                },
                "CAPE": {
                    "url": "http://textures.minecraft.net/texture/cape789"
                }
            }
        });
        let resp = serde_json::json!({
            "id": "069a79f444e94726a5befca90e38aaf5",
            "name": "Notch",
            "properties": [{
                "name": "textures",
                "value": encode_b64(payload.to_string().as_bytes())
            }]
        });
        let parsed = parse_mojang_session_profile(resp.to_string().as_bytes())?;
        assert_eq!(parsed.name, "Notch");
        assert_eq!(
            parsed.skin_url,
            "https://textures.minecraft.net/texture/abc123"
        );
        assert_eq!(parsed.model, SkinArmModel::Slim);
        assert_eq!(
            parsed.cape_url.as_deref(),
            Some("https://textures.minecraft.net/texture/cape789")
        );
        Ok(())
    }

    #[test]
    fn parses_msa_profile_and_builds_valid_multipart_upload() -> Result<()> {
        let json = serde_json::json!({
            "id": "uuid-1",
            "name": "Player",
            "skins": [
                {"id": "s1", "state": "INACTIVE", "url": "http://textures.minecraft.net/old", "variant": "CLASSIC"},
                {"id": "s2", "state": "ACTIVE", "url": "http://textures.minecraft.net/new", "variant": "SLIM"}
            ],
            "capes": [
                {"id": "c1", "state": "ACTIVE", "url": "http://textures.minecraft.net/cape1", "alias": "Migrator"}
            ]
        });
        let profile = parse_minecraft_profile_msa(json.to_string().as_bytes())?;
        assert_eq!(profile.skin_id, "s2");
        assert_eq!(profile.skin_url, "https://textures.minecraft.net/new");
        assert_eq!(profile.skin_variant, SkinArmModel::Slim);
        assert_eq!(profile.current_cape, "c1");
        assert_eq!(profile.capes[0].alias, "Migrator");

        let body = build_skin_upload_multipart("BOUND", b"PNGDATA", SkinArmModel::Slim);
        let text = String::from_utf8_lossy(&body);
        assert!(text.contains("name=\"file\"; filename=\"skin.png\""));
        assert!(text.contains("Content-Type: image/png\r\n\r\nPNGDATA"));
        assert!(text.contains("name=\"variant\"\r\n\r\nSLIM"));
        Ok(())
    }

    fn test_png_bytes(w: u32, h: u32, rgba: [u8; 4]) -> Vec<u8> {
        let mut buf = Vec::new();
        image::RgbaImage::from_pixel(w, h, image::Rgba(rgba))
            .write_to(&mut std::io::Cursor::new(&mut buf), image::ImageFormat::Png)
            .expect("encode test png");
        buf
    }

    fn read_req_line(stream: &mut std::net::TcpStream) -> String {
        use std::io::{BufRead, BufReader};
        let mut reader = BufReader::new(stream);
        let mut first = String::new();
        let _ = reader.read_line(&mut first);
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" || line == "\n" {
                break;
            }
        }
        first
    }

    fn write_bytes_response(stream: &mut std::net::TcpStream, status: &str, headers: &str, ctype: &str, body: &[u8]) {
        let resp = format!(
            "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\n{headers}Connection: close\r\n\r\n",
            body.len()
        );
        let _ = stream.write_all(resp.as_bytes());
        let _ = stream.write_all(body);
        let _ = stream.flush();
    }

    #[test]
    fn download_skin_from_url_with_progress_reports_transfer_progress_and_aborts() -> Result<()> {
        use std::net::TcpListener;
        use std::time::Duration;

        let png = test_png_bytes(64, 64, [40, 120, 220, 255]);
        let png_len = png.len() as u64;
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let base = format!("http://{}", listener.local_addr()?);

        let png_srv = png.clone();
        let server = std::thread::spawn(move || {
            let (mut s1, _) = listener.accept().unwrap();
            let req = read_req_line(&mut s1);
            assert!(req.starts_with("GET /hero.png "));
            write_bytes_response(&mut s1, "200 OK", "", "image/png", &png_srv);
        });

        let client = crate::system::http::direct_test_client(Duration::from_secs(3));
        let progress = crate::system::progress::TaskProgress::noop();
        let (bytes, stem, normalized) = download_skin_from_url_with_client_and_progress(
            &client,
            &format!("{base}/hero.png"),
            Some(&progress),
        )?;
        server.join().unwrap();
        assert_eq!(bytes, png);
        assert_eq!(stem, "hero");
        assert_eq!(normalized, format!("{base}/hero.png"));
        let snap = progress.snapshot();
        assert!(!snap.is_multi_step);
        assert_eq!(snap.current, png_len);
        assert_eq!(snap.total, Some(png_len));
        assert!(!snap.details.is_empty());

        let abort_prog = crate::system::progress::TaskProgress::noop();
        abort_prog.abort();
        let err = download_skin_from_url_with_client_and_progress(
            &client,
            &format!("{base}/never.png"),
            Some(&abort_prog),
        )
        .unwrap_err();
        assert!(err.to_string().to_ascii_lowercase().contains("cancel"), "got {err:#}");
        Ok(())
    }

    #[test]
    #[ignore = "downloads a public Minecraft skin through Mojang profile services"]
    fn live_public_skin_import_uses_mojang_texture_services() -> Result<()> {
        let root = tempfile::tempdir()?;
        let capes = root.path().join("capes");
        let progress = TaskProgress::noop();
        let skin = lookup_player_skin_with_progress("jeb_", Some(&capes), Some(&progress))?;
        assert_eq!(skin.profile.name, "jeb_");
        assert!(skin.profile.skin_url.starts_with("https://textures.minecraft.net/texture/"));
        let decoded = crate::skins::model::decode_skin_bytes(&skin.skin_png)?;
        assert_eq!(decoded.dimensions(), (64, 64));
        if skin.profile.cape_url.is_some() {
            let cape_id = skin.cape_id.context("Advertised cape was not cached")?;
            let path = capes.join(format!("{cape_id}.png"));
            crate::skins::model::load_cape_image(&path)?;
            let (cape, _) = legacy_player_texture("jeb_", true)?.context("Advertised legacy cape was not returned")?;
            decode_cape_bytes(&cape)?;
        }
        let (legacy_skin, _) = legacy_player_texture("jeb_", false)?.context("Legacy skin was not returned")?;
        decode_skin_bytes(&legacy_skin)?;
        Ok(())
    }

    #[test]
    fn lookup_player_skin_reports_missing_user_through_service() -> Result<()> {
        let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
        let base = format!("http://{}/lookup/", listener.local_addr()?);
        let service = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let line = read_req_line(&mut stream);
            write_bytes_response(&mut stream, "404 Not Found", "", "application/json", b"{}");
            line
        });
        let client = crate::system::http::direct_test_client(std::time::Duration::from_secs(3));
        let result = lookup_player_skin_with_clients_and_progress(
            &client, &client, &base, &base, "AuditBadName!", None, None,
        );
        let err = result.err().expect("missing user");
        assert!(err.to_string().starts_with("Unable to find Minecraft user"), "{err:#}");
        assert!(service.join().unwrap().starts_with("GET /lookup/AuditBadName! "));
        Ok(())
    }

    #[test]
    fn lookup_player_skin_with_progress_drives_multistep_and_aborts_mid_sequence() -> Result<()> {
        use std::net::TcpListener;
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::time::Duration;

        let skin_png = test_png_bytes(64, 64, [10, 200, 90, 255]);
        let cape_png = test_png_bytes(64, 32, [200, 30, 30, 255]);
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let base = format!("http://{}", listener.local_addr()?);

        let payload = serde_json::json!({
            "timestamp": 1,
            "profileId": "069a79f444e94726a5befca90e38aaf5",
            "profileName": "Notch",
            "textures": {
                "SKIN": { "url": format!("{base}/skin.png"), "metadata": { "model": "slim" } },
                "CAPE": { "url": format!("{base}/cape_abc.png") }
            }
        });
        let session_body = serde_json::json!({
            "id": "069a79f444e94726a5befca90e38aaf5",
            "name": "Notch",
            "properties": [{
                "name": "textures",
                "value": encode_b64(payload.to_string().as_bytes())
            }]
        })
        .to_string();

        let skin_srv = skin_png.clone();
        let cape_srv = cape_png;
        let session_srv = session_body;
        let srv1 = std::thread::spawn(move || {
            for _ in 0..4 {
                let (mut s, _) = listener.accept().unwrap();
                let line = read_req_line(&mut s);
                if line.starts_with("GET /lookup/Notch ") {
                    write_bytes_response(
                        &mut s,
                        "200 OK",
                        "",
                        "application/json",
                        br#"{"id":"069a79f444e94726a5befca90e38aaf5"}"#,
                    );
                } else if line.starts_with("GET /session/069a79f444e94726a5befca90e38aaf5 ") {
                    write_bytes_response(&mut s, "200 OK", "", "application/json", session_srv.as_bytes());
                } else if line.starts_with("GET /skin.png ") {
                    write_bytes_response(&mut s, "200 OK", "", "image/png", &skin_srv);
                } else if line.starts_with("GET /cape_abc.png ") {
                    write_bytes_response(&mut s, "200 OK", "", "image/png", &cape_srv);
                }
            }
        });

        let dir = tempfile::tempdir()?;
        let capes_dir = dir.path().join("capes");
        let client = crate::system::http::direct_test_client(Duration::from_secs(3));
        let progress = crate::system::progress::TaskProgress::noop();
        let res = lookup_player_skin_with_clients_and_progress(
            &client,
            &client,
            &format!("{base}/lookup/"),
            &format!("{base}/session/"),
            "Notch",
            Some(&capes_dir),
            Some(&progress),
        )?;
        srv1.join().unwrap();
        assert_eq!(res.skin_png, skin_png);
        assert_eq!(res.cape_id.as_deref(), Some("cape_abc"));
        assert!(capes_dir.join("cape_abc.png").is_file());
        let snap = progress.snapshot();
        assert!(snap.is_multi_step);
        assert!(snap.steps.len() >= 4, "expected 4 steps, got {:?}", snap.steps);
        assert!(
            snap.steps
                .iter()
                .all(|s| s.state == crate::system::progress::TaskStepState::Succeeded)
        );
        assert_eq!(snap.current, 4);
        assert_eq!(snap.total, Some(4));

        // Abort mid-sequence right after UUID lookup; profile/skin/cape must never be requested.
        let listener2 = TcpListener::bind("127.0.0.1:0")?;
        let base2 = format!("http://{}", listener2.local_addr()?);
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_s = Arc::clone(&hits);
        let abort_prog = crate::system::progress::TaskProgress::noop();
        let abort_s = Arc::clone(&abort_prog);
        let srv2 = std::thread::spawn(move || {
            let (mut s, _) = listener2.accept().unwrap();
            let line = read_req_line(&mut s);
            hits_s.fetch_add(1, Ordering::Relaxed);
            assert!(line.starts_with("GET /lookup/Notch "));
            abort_s.abort();
            write_bytes_response(
                &mut s,
                "200 OK",
                "",
                "application/json",
                br#"{"id":"069a79f444e94726a5befca90e38aaf5"}"#,
            );
        });
        let capes_dir2 = dir.path().join("capes2");
        let err = lookup_player_skin_with_clients_and_progress(
            &client,
            &client,
            &format!("{base2}/lookup/"),
            &format!("{base2}/session/"),
            "Notch",
            Some(&capes_dir2),
            Some(&abort_prog),
        )
        .unwrap_err();
        srv2.join().unwrap();
        assert!(err.to_string().to_ascii_lowercase().contains("cancel"), "got {err:#}");
        assert_eq!(hits.load(Ordering::Relaxed), 1);
        assert!(!capes_dir2.exists());
        Ok(())
    }

    #[test]
    fn download_cape_to_path_with_step_handles_429_retry_after_and_cancel() -> Result<()> {
        use std::net::TcpListener;
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        use std::time::Duration;

        let cape_png = test_png_bytes(64, 32, [220, 180, 30, 255]);
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let base = format!("http://{}", listener.local_addr()?);
        let attempts = Arc::new(AtomicUsize::new(0));
        let attempts_s = Arc::clone(&attempts);
        let cape_srv = cape_png.clone();

        let srv = std::thread::spawn(move || {
            for idx in 0..2 {
                let (mut s, _) = listener.accept().unwrap();
                let line = read_req_line(&mut s);
                assert!(line.starts_with("GET /cape.png "));
                attempts_s.fetch_add(1, Ordering::Relaxed);
                if idx == 0 {
                    write_bytes_response(
                        &mut s,
                        "429 Too Many Requests",
                        "Retry-After: 0\r\n",
                        "text/plain",
                        b"slow down",
                    );
                } else {
                    write_bytes_response(&mut s, "200 OK", "", "image/png", &cape_srv);
                }
            }
        });

        let dir = tempfile::tempdir()?;
        let dest = dir.path().join("capes").join("c1.png");
        let client = crate::system::http::direct_test_client(Duration::from_secs(3));
        let progress = crate::system::progress::TaskProgress::noop();
        let cancel = AtomicBool::new(false);
        let url = Url::parse(&format!("{base}/cape.png"))?;
        let item = [(url, dest.clone())];
        crate::system::http::run_download_job(
            &item,
            crate::system::http::DownloadJobOptions {
                job_name: "Fetching capes...",
                workers: 1,
                max_tries: 0,
                ask_retry: false,
            },
            Some(&progress),
            &cancel,
            |(u, _)| Some(u.clone()),
            |(u, path), step, c| {
                download_cape_to_path_with_step(&client, u.as_str(), path, Some(step), c).map(|_| ())
            },
        )?;
        srv.join().unwrap();
        assert_eq!(attempts.load(Ordering::Relaxed), 2);
        assert!(dest.is_file());
        assert_eq!(fs::read(&dest)?, cape_png);

        let bad_dest = dir.path().join("capes").join("bad.png");
        let cancelled = AtomicBool::new(true);
        let err = download_cape_to_path_with_step(
            &client,
            &format!("{base}/cape.png"),
            &bad_dest,
            None,
            &cancelled,
        )
        .unwrap_err();
        assert!(err.is_cancelled);
        assert!(!bad_dest.exists());
        let entries: Vec<_> = fs::read_dir(dir.path().join("capes"))?
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(entries, vec!["c1.png".to_owned()]);
        Ok(())
    }

    #[test]
    fn cancelled_http_responses_report_cancellation_instead_of_http_status() -> Result<()> {
        use std::net::TcpListener;
        use std::sync::Arc;
        use std::sync::atomic::AtomicBool;
        use std::time::Duration;

        let listener = TcpListener::bind("127.0.0.1:0")?;
        let base = format!("http://{}", listener.local_addr()?);
        let client = crate::system::http::direct_test_client(Duration::from_secs(3));
        let skin_png = test_png_bytes(64, 64, [20, 40, 60, 255]);

        // 1. lookup_player_skin_with_clients_and_progress returns cancellation even when server replies 500.
        let abort_prog = crate::system::progress::TaskProgress::noop();
        let abort_srv = Arc::clone(&abort_prog);
        let srv_lookup = std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let _ = read_req_line(&mut s);
            abort_srv.abort();
            write_bytes_response(&mut s, "500 Internal Server Error", "", "text/plain", b"err");
        });
        let err = lookup_player_skin_with_clients_and_progress(
            &client,
            &client,
            &format!("{base}/lookup/"),
            &format!("{base}/session/"),
            "Notch",
            None,
            Some(&abort_prog),
        )
        .unwrap_err();
        srv_lookup.join().unwrap();
        assert!(err.to_string().to_ascii_lowercase().contains("cancel"), "got {err:#}");
        assert!(!err.to_string().contains("500"), "unexpected raw status in {err:#}");

        // 2. upload / change_cape / delete *_with_url_and_cancel return cancellation even on HTTP 500.
        for kind in ["upload", "cape", "delete"] {
            let l = TcpListener::bind("127.0.0.1:0")?;
            let url = format!("http://{}/op", l.local_addr()?);
            let cancel = Arc::new(AtomicBool::new(false));
            let cancel_srv = Arc::clone(&cancel);
            let srv = std::thread::spawn(move || {
                let (mut s, _) = l.accept().unwrap();
                let _ = read_req_line(&mut s);
                cancel_srv.store(true, Ordering::Relaxed);
                write_bytes_response(&mut s, "500 Internal Server Error", "", "text/plain", b"err");
            });
            let res = match kind {
                "upload" => upload_skin_with_url_and_cancel(
                    &client,
                    &url,
                    "tok",
                    &skin_png,
                    SkinArmModel::Classic,
                    &cancel,
                ),
                "cape" => change_active_cape_with_url_and_cancel(&client, &url, "tok", "c1", &cancel),
                _ => delete_active_skin_with_url_and_cancel(&client, &url, "tok", &cancel),
            };
            srv.join().unwrap();
            let err = res.unwrap_err();
            assert!(err.to_string().to_ascii_lowercase().contains("cancel"), "{kind}: got {err:#}");
            assert!(!err.to_string().contains("500"), "{kind}: unexpected raw status in {err:#}");
        }
        Ok(())
    }
}
