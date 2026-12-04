use std::fs;
use std::io::Write;
use std::path::Path;

use anyhow::{Context, Result, bail, ensure};
use reqwest::Url;
use reqwest::blocking::Client;
use serde::Deserialize;
use tempfile::NamedTempFile;
use uuid::Uuid;

use super::model::{MAX_CAPE_BYTES, MAX_SKIN_BYTES, SkinArmModel, decode_cape_bytes, decode_skin_bytes, sanitize_skin_stem};
use crate::instances::servers_dat::decode_server_icon;
use crate::system::http::{api_client, asset_client, read_limited_bytes};

const MAX_PROFILE_BYTES: u64 = 2 * 1024 * 1024;

pub const SKIN_URL_STEVE: &str =
    "https://textures.minecraft.net/texture/1a4af718455d4aab528e7a61f86fa25e6a369d1768dcb13f7df319a713eb810b";
pub const SKIN_URL_ALEX: &str =
    "https://textures.minecraft.net/texture/83cee5ca6afcdb171285aa00e8049c297b2dbeba0efb8ff970a5677a1b644032";

const MOJANG_LOOKUP_URL: &str = "https://api.minecraftservices.com/minecraft/profile/lookup/name/";
const MOJANG_SESSION_URL: &str = "https://sessionserver.mojang.com/session/minecraft/profile/";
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

/// Parses a Mojang session server profile JSON response into skin URL, arm variant, and cape URL.
pub fn parse_mojang_session_profile(bytes: &[u8]) -> Result<MojangSkinProfile> {
    let resp: MojangSessionResponse =
        serde_json::from_slice(bytes).context("Parse Mojang player profile")?;
    ensure!(!resp.id.trim().is_empty(), "Minecraft profile ID is empty");

    let encoded = resp
        .properties
        .iter()
        .find(|prop| prop.name == "textures" && !prop.value.is_empty())
        .map(|prop| prop.value.as_str())
        .context("Mojang profile contains no textures property")?;
    let payload_bytes =
        decode_server_icon(encoded).context("Decode Base64 Mojang textures payload")?;
    let payload: TexturePayload =
        serde_json::from_slice(&payload_bytes).context("Parse decoded Mojang textures JSON")?;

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

pub fn download_skin_from_url(raw_url: &str) -> Result<(Vec<u8>, String, String)> {
    let api = asset_client()?;
    let url = validate_skin_download_url(raw_url)?;
    let normalized_url = normalize_minecraft_texture_url(url.as_str());
    let response = api
        .get(normalized_url.as_str())
        .send()
        .with_context(|| format!("Download skin from {normalized_url}"))?;
    let status = response.status();
    ensure!(
        status.is_success(),
        "Unable to download skin ({status}) from {normalized_url}"
    );
    let bytes = read_limited_bytes(response, MAX_SKIN_BYTES, None)?;
    let _ = decode_skin_bytes(&bytes)?;
    let stem = url
        .path_segments()
        .and_then(|mut segments| segments.next_back())
        .and_then(|s| (!s.is_empty()).then_some(s))
        .and_then(|s| sanitize_skin_stem(s).ok())
        .unwrap_or_else(|| "skin".to_owned());
    Ok((bytes, stem, normalized_url))
}

pub fn lookup_player_skin(
    username: &str,
    capes_dir: Option<&Path>,
) -> Result<DownloadedUserSkin> {
    let api = api_client()?;
    let assets = asset_client()?;
    lookup_player_skin_with_clients(
        &api,
        &assets,
        MOJANG_LOOKUP_URL,
        MOJANG_SESSION_URL,
        username,
        capes_dir,
    )
}

pub(crate) fn lookup_player_skin_with_clients(
    api: &Client,
    assets: &Client,
    lookup_base: &str,
    session_base: &str,
    username: &str,
    capes_dir: Option<&Path>,
) -> Result<DownloadedUserSkin> {
    let trimmed = username.trim();
    ensure!(!trimmed.is_empty(), "Enter a Minecraft username first");
    ensure!(
        trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_')
            && trimmed.len() <= 24,
        "Invalid Minecraft username: {trimmed}"
    );

    let lookup_url = format!("{}{}", lookup_base, trimmed);
    let uuid_resp = api
        .get(&lookup_url)
        .send()
        .with_context(|| format!("Look up UUID for '{trimmed}'"))?;
    ensure!(
        uuid_resp.status().is_success(),
        "Unable to find Minecraft user '{trimmed}' ({})",
        uuid_resp.status()
    );
    let uuid_bytes = read_limited_bytes(uuid_resp, MAX_PROFILE_BYTES, None)?;
    let lookup: MojangNameLookup =
        serde_json::from_slice(&uuid_bytes).context("Parse Mojang user UUID response")?;
    ensure!(
        !lookup.id.trim().is_empty(),
        "Minecraft user '{trimmed}' has an empty UUID"
    );

    let session_url = format!("{}{}", session_base, lookup.id.trim());
    let profile_resp = api
        .get(&session_url)
        .send()
        .with_context(|| format!("Fetch profile for '{trimmed}'"))?;
    ensure!(
        profile_resp.status().is_success(),
        "Failed to fetch profile for '{trimmed}' ({})",
        profile_resp.status()
    );
    let profile_bytes = read_limited_bytes(profile_resp, MAX_PROFILE_BYTES, None)?;
    let profile = parse_mojang_session_profile(&profile_bytes)?;

    let skin_resp = assets
        .get(&profile.skin_url)
        .send()
        .with_context(|| format!("Download skin for '{trimmed}'"))?;
    ensure!(
        skin_resp.status().is_success(),
        "Failed to download skin for '{trimmed}' ({})",
        skin_resp.status()
    );
    let skin_png = read_limited_bytes(skin_resp, MAX_SKIN_BYTES, None)?;
    let _ = decode_skin_bytes(&skin_png)?;

    let mut cape_id = None;
    if let Some(cape_url) = &profile.cape_url
        && let Ok(cape_resp) = assets.get(cape_url).send()
        && cape_resp.status().is_success()
        && let Ok(bytes) = read_limited_bytes(cape_resp, MAX_CAPE_BYTES, None)
        && decode_cape_bytes(&bytes).is_ok()
    {
        let cid = cape_url
            .rsplit('/')
            .next()
            .and_then(|seg| sanitize_skin_stem(seg).ok())
            .filter(|seg| !seg.is_empty())
            .unwrap_or_else(|| format!("cape-{}", profile.id));
        if let Some(dir) = capes_dir
            && fs::create_dir_all(dir).is_ok()
        {
            let target = dir.join(format!("{cid}.png"));
            if !target.exists()
                && let Ok(mut temp) = NamedTempFile::new_in(dir)
                && temp.write_all(&bytes).is_ok()
            {
                let _ = temp.persist(&target);
            }
        }
        cape_id = Some(cid);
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

pub fn delete_active_skin(access_token: &str) -> Result<()> {
    let client = api_client()?;
    let url = mc_skin_active_url();
    delete_active_skin_with_url(&client, &url, access_token)
}

pub(crate) fn delete_active_skin_with_url(
    client: &Client,
    url: &str,
    access_token: &str,
) -> Result<()> {
    let resp = client
        .delete(url)
        .bearer_auth(access_token)
        .send()
        .context("Delete active Minecraft skin")?;
    ensure!(
        resp.status().is_success(),
        "Failed to delete active skin ({})",
        resp.status()
    );
    Ok(())
}

pub fn upload_skin(access_token: &str, png_bytes: &[u8], model: SkinArmModel) -> Result<()> {
    let _ = decode_skin_bytes(png_bytes)?;
    let client = api_client()?;
    let url = mc_skins_url();
    upload_skin_with_url(&client, &url, access_token, png_bytes, model)
}

pub(crate) fn upload_skin_with_url(
    client: &Client,
    url: &str,
    access_token: &str,
    png_bytes: &[u8],
    model: SkinArmModel,
) -> Result<()> {
    let boundary = format!("----PrismRustBoundary{}", Uuid::new_v4().simple());
    let body = build_skin_upload_multipart(&boundary, png_bytes, model);
    let resp = client
        .post(url)
        .bearer_auth(access_token)
        .header(
            reqwest::header::CONTENT_TYPE,
            format!("multipart/form-data; boundary={boundary}"),
        )
        .body(body)
        .send()
        .context("Upload Minecraft skin")?;
    if !resp.status().is_success() {
        let status = resp.status();
        bail!("Failed to upload skin ({status})");
    }
    Ok(())
}

pub fn change_active_cape(access_token: &str, cape_id: &str) -> Result<()> {
    let client = api_client()?;
    let url = mc_cape_active_url();
    change_active_cape_with_url(&client, &url, access_token, cape_id)
}

pub fn download_cape_to_path(url: &str, dest: &Path) -> Result<image::RgbaImage> {
    let normalized = normalize_minecraft_texture_url(url);
    ensure!(!normalized.trim().is_empty(), "Missing cape texture URL");
    let client = asset_client()?;
    let resp = client
        .get(&normalized)
        .send()
        .with_context(|| format!("Download cape from {normalized}"))?;
    ensure!(
        resp.status().is_success(),
        "Unable to download cape ({}) from {normalized}",
        resp.status()
    );
    let bytes = read_limited_bytes(resp, MAX_CAPE_BYTES, None)?;
    let decoded = decode_cape_bytes(&bytes)?;
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("Create capes folder {}", parent.display()))?;
    }
    fs::write(dest, &bytes).with_context(|| format!("Save cape PNG {}", dest.display()))?;
    Ok(decoded)
}

pub(crate) fn change_active_cape_with_url(
    client: &Client,
    url: &str,
    access_token: &str,
    cape_id: &str,
) -> Result<()> {
    let builder = if cape_id.trim().is_empty() {
        client.delete(url)
    } else {
        client
            .put(url)
            .json(&serde_json::json!({ "capeId": cape_id.trim() }))
    };
    let resp = builder
        .bearer_auth(access_token)
        .send()
        .context("Update active Minecraft cape")?;
    ensure!(
        resp.status().is_success(),
        "Failed to change active cape ({})",
        resp.status()
    );
    Ok(())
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
}
