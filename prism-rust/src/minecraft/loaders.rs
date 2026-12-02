use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Write;
use std::path::Path;
use std::sync::atomic::AtomicBool;

use anyhow::{Context, Result, ensure};
use reqwest::{Url, blocking::Client, redirect::Policy};
use tempfile::NamedTempFile;

use sha2::{Digest, Sha256};

use crate::system::http::{self, DynamicClientCache};

use super::assets_libs::{
    check_cancelled, download_client, extend_url, fetch_json, get, read_json_file, segment,
    verified_download,
};
use super::library_order;
use super::models::{
    Argument, Arguments, LiteLoaderManifest, LoaderProfile, LoaderVersionEntry,
    LoaderVersionInfo, MavenLibrary, MinecraftLoader, Version, VersionDetails, VersionManifest,
};
use super::{MANIFEST_FRESHNESS, METADATA_LIMIT};

fn version_manifest_url() -> String {
    crate::build_config::endpoints::mojang_version_manifest()
}

pub fn versions() -> Result<Vec<Version>> {
    Ok(fetch_manifest(&download_client()?)?.versions)
}

pub(super) fn sort_loader_version_entries(entries: &mut [LoaderVersionEntry]) {
    entries.sort_by(|a, b| {
        let stable_a = a.loader.stable.unwrap_or(!a.loader.version.contains('-'));
        let stable_b = b.loader.stable.unwrap_or(!b.loader.version.contains('-'));
        stable_b
            .cmp(&stable_a)
            .then_with(|| library_order::compare_versions(&b.loader.version, &a.loader.version))
    });
}

fn iso_from_epoch_secs(secs: i64) -> String {
    let days = secs.div_euclid(86_400) + 719_468;
    let era = days.div_euclid(146_097);
    let doe = days.rem_euclid(146_097) as u32;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = i64::from(yoe) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };

    let time_of_day = secs.rem_euclid(86_400);
    let hour = time_of_day / 3600;
    let minute = (time_of_day % 3600) / 60;
    let second = time_of_day % 60;
    format!("{y:04}-{m:02}-{d:02}T{hour:02}:{minute:02}:{second:02}Z")
}

pub(super) fn direct_loader_infos_from_entries(
    mut entries: Vec<LoaderVersionEntry>,
) -> Vec<LoaderVersionInfo> {
    sort_loader_version_entries(&mut entries);
    let mut seen = HashSet::new();
    let mut marked_recommended = false;
    entries
        .into_iter()
        .filter(|entry| seen.insert(entry.loader.version.clone()))
        .map(|entry| {
            let stable = entry.loader.stable.unwrap_or(!entry.loader.version.contains('-'));
            let recommended = if stable && !marked_recommended {
                marked_recommended = true;
                true
            } else {
                false
            };
            LoaderVersionInfo {
                version: entry.loader.version,
                release_time: String::new(),
                kind: if stable { "release" } else { "beta" }.to_string(),
                recommended,
            }
        })
        .collect()
}

/// Loader versions straight from the Fabric or Quilt metadata service, stable
/// builds first and newest first within each group.
fn direct_loader_version_infos(
    base: &str,
    minecraft_version: &str,
) -> Result<Vec<LoaderVersionInfo>> {
    let url = extend_url(base, [segment(minecraft_version)?])?;
    let entries: Vec<LoaderVersionEntry> = fetch_json(&download_client()?, url.as_ref())?;
    Ok(direct_loader_infos_from_entries(entries))
}

pub(super) fn parse_maven_metadata_versions(xml: &str) -> Vec<String> {
    let mut versions = Vec::new();
    let mut rest = xml;
    while let Some(start) = rest.find("<version>") {
        let after_tag = &rest[start + "<version>".len()..];
        if let Some(end) = after_tag.find("</version>") {
            let ver = after_tag[..end].trim();
            if !ver.is_empty() {
                versions.push(ver.to_string());
            }
            rest = &after_tag[end + "</version>".len()..];
        } else {
            break;
        }
    }
    versions
}

pub(super) fn neoforge_version_matches(neo_ver: &str, mc_ver: &str) -> bool {
    neo_ver.starts_with(&format!("{mc_ver}."))
        || mc_ver
            .strip_prefix("1.")
            .is_some_and(|stripped| neo_ver.starts_with(&format!("{stripped}.")))
        || (mc_ver == "1.20.1" && neo_ver.starts_with("47.1."))
}

fn direct_neoforge_version_infos(minecraft_version: &str) -> Result<Vec<LoaderVersionInfo>> {
    let url = crate::build_config::endpoints::neoforge_maven_metadata();
    let mut versions = fetch_maven_versions(&download_client()?, &url)?;
    versions.retain(|v| neoforge_version_matches(v, minecraft_version));
    versions.sort_by(|a, b| library_order::compare_versions(b, a));
    let mut seen = HashSet::new();
    Ok(versions
        .into_iter()
        .filter(|v| seen.insert(v.clone()))
        .map(|version| LoaderVersionInfo {
            version,
            release_time: String::new(),
            kind: String::new(),
            recommended: false,
        })
        .collect())
}

pub(super) fn filter_forge_versions(
    all_versions: &[String],
    minecraft_version: &str,
    recommended: Option<&str>,
) -> Vec<String> {
    let prefix = format!("{minecraft_version}-");
    let mut matching: Vec<String> = all_versions
        .iter()
        .filter_map(|raw| {
            raw.strip_prefix(&prefix).map(|stripped| {
                stripped
                    .strip_suffix(&format!("-{minecraft_version}"))
                    .unwrap_or(stripped)
                    .to_string()
            })
        })
        .collect();

    matching.sort_by(|a, b| library_order::compare_versions(b, a));
    let mut seen = HashSet::new();
    matching.retain(|v| seen.insert(v.clone()));

    if let Some(rec) = recommended
        && let Some(pos) = matching.iter().position(|v| v == rec)
    {
        let rec_ver = matching.remove(pos);
        matching.insert(0, rec_ver);
    }

    matching
}

fn direct_forge_version_infos(minecraft_version: &str) -> Result<Vec<LoaderVersionInfo>> {
    use super::models::ForgePromotions;
    let client = download_client()?;
    let maven_url = crate::build_config::endpoints::forge_maven_metadata();
    let raw_versions = fetch_maven_versions(&client, &maven_url)?;

    let promo_url = crate::build_config::endpoints::forge_promotions();
    let recommended = fetch_json::<ForgePromotions>(&client, &promo_url)
        .ok()
        .and_then(|p| p.promos.get(&format!("{minecraft_version}-recommended")).cloned());

    let versions = filter_forge_versions(&raw_versions, minecraft_version, recommended.as_deref());
    Ok(versions
        .into_iter()
        .map(|version| LoaderVersionInfo {
            recommended: recommended.as_deref() == Some(version.as_str()),
            version,
            release_time: String::new(),
            kind: String::new(),
        })
        .collect())
}

fn fetch_maven_versions(client: &Client, url: &str) -> Result<Vec<String>> {
    let bytes = http::read_limited_bytes(get(client, url)?, METADATA_LIMIT, None)?;
    Ok(parse_maven_metadata_versions(&String::from_utf8_lossy(&bytes)))
}

fn parse_liteloader_timestamp(value: Option<&serde_json::Value>) -> String {
    let secs = match value {
        Some(serde_json::Value::String(s)) => s.trim().parse::<i64>().ok(),
        Some(serde_json::Value::Number(n)) => n.as_i64(),
        _ => None,
    };
    match secs {
        Some(ts) if ts > 0 => iso_from_epoch_secs(ts),
        _ => String::new(),
    }
}

pub(super) fn liteloader_infos_from_manifest(
    manifest: &LiteLoaderManifest,
    minecraft_version: &str,
) -> Vec<LoaderVersionInfo> {
    let Some(data) = manifest.versions.get(minecraft_version) else {
        return Vec::new();
    };

    let mut extracted: Vec<LoaderVersionInfo> = Vec::new();
    let mut extract_from_obj = |obj: &serde_json::Map<String, serde_json::Value>, default_kind: &str| {
        if let Some(ver) = obj.get("version").and_then(|v| v.as_str()) {
            let release_time = parse_liteloader_timestamp(obj.get("timestamp"));
            let kind = obj
                .get("stream")
                .and_then(|s| s.as_str())
                .map(|s| s.trim().to_ascii_lowercase())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| default_kind.to_string());
            extracted.push(LoaderVersionInfo {
                version: ver.to_string(),
                release_time,
                kind,
                recommended: false,
            });
        }
    };
    let mut extract_versions =
        |map: &Option<HashMap<String, serde_json::Value>>, default_kind: &str| {
            if let Some(entries) = map {
                for (key, val) in entries {
                    if key == "latest" {
                        continue;
                    }
                    if let Some(obj) = val.as_object() {
                        for (k, v) in obj {
                            if k == "latest" {
                                continue;
                            }
                            if let Some(nested) = v.as_object() {
                                extract_from_obj(nested, default_kind);
                            }
                        }
                        extract_from_obj(obj, default_kind);
                    }
                }
            }
        };

    extract_versions(&data.artefacts, "");
    extract_versions(&data.snapshots, "snapshot");

    extracted.sort_by(|a, b| library_order::compare_versions(&b.version, &a.version));
    let mut deduped: Vec<LoaderVersionInfo> = Vec::new();
    for info in extracted {
        if let Some(existing) = deduped.iter_mut().find(|item| item.version == info.version) {
            if existing.release_time.is_empty() && !info.release_time.is_empty() {
                existing.release_time = info.release_time;
            }
            if existing.kind.is_empty() && !info.kind.is_empty() {
                existing.kind = info.kind;
            }
        } else {
            deduped.push(info);
        }
    }
    deduped
}

fn direct_liteloader_version_infos(minecraft_version: &str) -> Result<Vec<LoaderVersionInfo>> {
    let url = crate::build_config::endpoints::liteloader_versions();
    let manifest: LiteLoaderManifest = fetch_json(&download_client()?, &url)?;
    Ok(liteloader_infos_from_manifest(&manifest, minecraft_version))
}

pub(super) fn enrich_loader_versions_with_meta(
    mut direct: Vec<LoaderVersionInfo>,
    meta_entries: &[crate::meta::MetaVersionEntry],
) -> Vec<LoaderVersionInfo> {
    let mut meta_map: HashMap<&str, &crate::meta::MetaVersionEntry> = HashMap::new();
    for entry in meta_entries {
        meta_map.entry(entry.version.as_str()).or_insert(entry);
    }

    let direct_has_recommended = direct.iter().any(|item| item.recommended);
    for item in &mut direct {
        if let Some(meta) = meta_map.get(item.version.as_str()) {
            if item.release_time.is_empty()
                && let Some(rt) = &meta.release_time
                && !rt.is_empty()
            {
                item.release_time = rt.clone();
            }
            if item.kind.is_empty() && !meta.kind.is_empty() {
                item.kind = meta.kind.clone();
            }
            if !direct_has_recommended && meta.recommended {
                item.recommended = true;
            }
        }
    }

    if !direct_has_recommended
        && let Some(pos) = direct.iter().position(|item| item.recommended)
    {
        let entry = direct.remove(pos);
        direct.insert(0, entry);
    }

    direct
}

pub fn loader_version_details(
    loader_uid: &str,
    minecraft_version: &str,
) -> Result<Vec<LoaderVersionInfo>> {
    let result = match loader_uid {
        "net.fabricmc.fabric-loader" => {
            let base = crate::build_config::endpoints::fabric_meta();
            if library_order::compare_versions(minecraft_version, "1.14").is_lt() {
                Ok(Vec::new())
            } else {
                direct_loader_version_infos(&base, minecraft_version)
            }
        }
        "org.quiltmc.quilt-loader" => {
            let base = crate::build_config::endpoints::quilt_meta();
            if library_order::compare_versions(minecraft_version, "1.14").is_lt() {
                Ok(Vec::new())
            } else {
                direct_loader_version_infos(&base, minecraft_version)
            }
        }
        "net.neoforged" => direct_neoforge_version_infos(minecraft_version),
        "net.minecraftforge" => direct_forge_version_infos(minecraft_version),
        "com.mumfrey.liteloader" => direct_liteloader_version_infos(minecraft_version),
        _ => Err(anyhow::anyhow!("Unknown loader uid {loader_uid}")),
    };

    match result {
        Ok(versions) => {
            if versions.is_empty() {
                Ok(versions)
            } else if let Ok(meta_entries) = crate::meta::MetaClient::default()
                .fetch_compatible_entries(loader_uid, minecraft_version)
            {
                Ok(enrich_loader_versions_with_meta(versions, &meta_entries))
            } else {
                Ok(versions)
            }
        }
        Err(_) => {
            // Fallback to Prism Meta if direct upstream request fails
            let meta_client = crate::meta::MetaClient::default();
            let entries =
                meta_client.fetch_compatible_entries(loader_uid, minecraft_version)?;
            Ok(entries
                .into_iter()
                .map(|entry| LoaderVersionInfo {
                    version: entry.version,
                    release_time: entry.release_time.unwrap_or_default(),
                    kind: entry.kind,
                    recommended: entry.recommended,
                })
                .collect())
        }
    }
}

pub fn loader_versions(loader_uid: &str, minecraft_version: &str) -> Result<Vec<String>> {
    Ok(loader_version_details(loader_uid, minecraft_version)?
        .into_iter()
        .map(|info| info.version)
        .collect())
}

pub(super) fn fetch_manifest(client: &Client) -> Result<VersionManifest> {
    fetch_json(client, &version_manifest_url()).context("Parse Minecraft version catalog")
}

pub(super) fn version_details(
    client: &Client,
    root: &Path,
    id: &str,
    cancelled: &AtomicBool,
) -> Result<VersionDetails> {
    segment(id)?;
    check_cancelled(cancelled)?;
    let versions = launch_manifest(root, id, || fetch_manifest(client))?;
    let entry = versions
        .versions
        .iter()
        .find(|version| version.id == id)
        .with_context(|| format!("Minecraft {id} is absent from the official catalog"))?;
    let path = root.join("versions").join(id).join(format!("{id}.json"));
    verified_download(
        client,
        &entry.url,
        &entry.sha1,
        None,
        METADATA_LIMIT,
        &path,
        cancelled,
    )?;
    let details: VersionDetails =
        read_json_file(&path, METADATA_LIMIT).context("Read Minecraft version metadata")?;
    ensure!(
        details.id == id,
        "Minecraft version metadata does not match the selected version"
    );
    Ok(details)
}

pub(super) fn launch_manifest(
    root: &Path,
    version: &str,
    download: impl FnOnce() -> Result<VersionManifest>,
) -> Result<VersionManifest> {
    let path = root.join("versions/version_manifest_v2.json");
    let contains_version =
        |manifest: &VersionManifest| manifest.versions.iter().any(|entry| entry.id == version);
    let cached = (|| {
        let metadata = fs::metadata(&path).ok()?;
        if !metadata.is_file() {
            return None;
        }
        // A modification time in the future (clock change) only makes the copy
        // stale; it must not make the offline fallback unusable.
        let fresh = metadata
            .modified()
            .ok()?
            .elapsed()
            .is_ok_and(|age| age < MANIFEST_FRESHNESS);
        let manifest = read_json_file(&path, METADATA_LIMIT).ok()?;
        contains_version(&manifest).then_some((manifest, fresh))
    })();
    if let Some((manifest, true)) = cached {
        return Ok(manifest);
    }
    let manifest = match download() {
        Ok(manifest) => manifest,
        Err(error) => return cached.map(|(manifest, _)| manifest).ok_or(error),
    };
    if let Some(parent) = path.parent() {
        // This cache helps future launches. The current manifest is usable immediately.
        let saved = (|| -> Result<()> {
            fs::create_dir_all(parent)?;
            let mut file = NamedTempFile::new_in(parent)?;
            file.write_all(&serde_json::to_vec(&manifest)?)?;
            file.persist(&path)?;
            Ok(())
        })();
        if let Err(error) = saved {
            eprintln!("Could not cache the Minecraft version list: {error:#}");
        }
    }
    Ok(manifest)
}

pub(super) fn read_loader_profile(
    client: &Client,
    root: &Path,
    loader: MinecraftLoader,
    game_version: &str,
    loader_version: &str,
    cancelled: &AtomicBool,
) -> Result<LoaderProfile> {
    check_cancelled(cancelled)?;
    let game_version = segment(game_version)?;
    let loader_version = segment(loader_version)?;
    let metadata_base = loader
        .metadata_url()
        .context("The loader has no Fabric or Quilt profile endpoint")?;
    let url = extend_url(
        &metadata_base,
        [game_version, loader_version, "profile", "json"],
    )?;
    let path = root
        .join("loader-profiles")
        .join(loader.uid())
        .join(game_version)
        .join(format!("{loader_version}.json"));
    let cached = || -> Result<LoaderProfile> {
        let profile = read_json_file(&path, METADATA_LIMIT)?;
        validate_loader_profile(&profile, game_version)?;
        Ok(profile)
    };
    if fs::symlink_metadata(&path)
        .ok()
        .filter(fs::Metadata::is_file)
        .and_then(|metadata| metadata.modified().ok()?.elapsed().ok())
        .is_some_and(|age| age < MANIFEST_FRESHNESS)
        && let Ok(profile) = cached()
    {
        return Ok(profile);
    }
    let response = match get(client, url.as_ref()) {
        Ok(response) => response,
        Err(error)
            if error
                .downcast_ref::<reqwest::Error>()
                .is_some_and(|error| error.is_connect() || error.is_timeout()) =>
        {
            return cached().or(Err(error));
        }
        Err(error) => return Err(error),
    };
    let body = crate::system::http::read_limited_bytes(response, METADATA_LIMIT, Some(cancelled))?;
    let profile = serde_json::from_slice(&body)
        .with_context(|| format!("Parse {} {loader_version} profile", loader.name()))?;
    validate_loader_profile(&profile, game_version)?;
    let save = (|| -> Result<()> {
        let parent = path
            .parent()
            .context("Loader metadata has no cache directory")?;
        fs::create_dir_all(parent)?;
        let mut file = NamedTempFile::new_in(parent)?;
        file.write_all(&body)?;
        file.persist(&path)?;
        Ok(())
    })();
    if let Err(error) = save {
        eprintln!("Could not cache loader metadata: {error:#}");
    }
    Ok(profile)
}

fn validate_loader_profile(profile: &LoaderProfile, game_version: &str) -> Result<()> {
    ensure!(
        profile.inherits_from == game_version,
        "Loader profile targets a different Minecraft version"
    );
    ensure!(
        profile.main_class.contains('.')
            && profile.main_class.split('.').all(|part| {
                !part.is_empty()
                    && part
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b"_$".contains(&c))
            }),
        "Loader profile has an invalid main class"
    );
    Ok(())
}

pub(super) fn read_liteloader_profile(
    client: &Client,
    root: &Path,
    game_version: &str,
    loader_version: &str,
    cancelled: &AtomicBool,
) -> Result<LoaderProfile> {
    check_cancelled(cancelled)?;
    let game_version = segment(game_version)?;
    let loader_version = segment(loader_version)?;
    let uid = MinecraftLoader::LiteLoader.uid();

    let cache_path = root
        .join("loader-profiles")
        .join(uid)
        .join(game_version)
        .join(format!("{loader_version}.json"));

    let fetch_verified_profile = || -> Result<serde_json::Value> {
        let meta_base = crate::build_config::endpoints::meta_base();
        let index_url = extend_url(&meta_base, [uid, "index.json"])?;
        let comp_name = format!("{loader_version}.json");
        let comp_url = extend_url(&meta_base, [uid, &comp_name])?;
        let index_bytes = read_liteloader_metadata(&index_url, cancelled)?;
        let index: crate::meta::MetaIndex = serde_json::from_slice(&index_bytes)
            .context("Parse Prism LiteLoader metadata index")?;
        ensure!(
            index.uid == uid && index.format_version == 1,
            "Unexpected Prism LiteLoader metadata index identity"
        );
        let entry = index
            .versions
            .iter()
            .find(|v| v.version == loader_version)
            .with_context(|| format!("Prism Meta has no LiteLoader release {loader_version}"))?;
        let expected_sha256 = entry
            .sha256
            .as_deref()
            .filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
            .context("LiteLoader metadata entry has no SHA-256 digest")?;

        let comp_bytes = read_liteloader_metadata(&comp_url, cancelled)?;
        ensure!(
            format!("{:x}", Sha256::digest(&comp_bytes)).eq_ignore_ascii_case(expected_sha256),
            "LiteLoader profile failed its SHA-256 integrity check"
        );
        let value: serde_json::Value = serde_json::from_slice(&comp_bytes)?;
        if let Some(parent) = cache_path.parent() {
            let _ = fs::create_dir_all(parent);
            if let Ok(mut tmp) = NamedTempFile::new_in(parent)
                && tmp.write_all(&comp_bytes).is_ok()
            {
                let _ = tmp.persist(&cache_path);
            }
        }
        Ok(value)
    };

    let raw_profile = match fetch_verified_profile() {
        Ok(value) => value,
        Err(err) => {
            if let Ok(cached) = read_json_file::<serde_json::Value>(&cache_path, METADATA_LIMIT) {
                cached
            } else {
                return Err(err);
            }
        }
    };

    check_cancelled(cancelled)?;
    let profile = build_liteloader_profile(game_version, loader_version, &raw_profile, || {
        let response = get(client, &crate::build_config::endpoints::liteloader_versions()).ok()?;
        let bytes = http::read_limited_bytes(response, METADATA_LIMIT, Some(cancelled)).ok()?;
        let manifest = serde_json::from_slice(&bytes).ok()?;
        liteloader_checksum(&manifest, game_version, loader_version)
    });
    check_cancelled(cancelled)?;
    profile
}

fn check_liteloader_meta_origin(url: &Url) -> Result<()> {
    ensure!(
        url.scheme() == "https"
            && url.host_str() == Some("meta.prismlauncher.org")
            && url.port_or_known_default() == Some(443)
            && url.username().is_empty()
            && url.password().is_none(),
        "Unrecognized LiteLoader metadata origin"
    );
    Ok(())
}

fn read_liteloader_metadata(url: &Url, cancelled: &AtomicBool) -> Result<Vec<u8>> {
    check_cancelled(cancelled)?;
    check_liteloader_meta_origin(url)?;
    static CLIENT: DynamicClientCache = DynamicClientCache::new();
    let client = CLIENT.get_or_init(|| {
        http::client_builder(http::configured_timeout())?
            .https_only(true)
            .redirect(Policy::none())
            .build()
            .context("Initialize LiteLoader metadata downloads")
    })?;
    let response = client.get(url.clone()).send().context("Request LiteLoader metadata")?;
    ensure!(
        response.status().is_success(),
        "LiteLoader metadata server returned HTTP {}",
        response.status()
    );
    http::read_limited_bytes(response, METADATA_LIMIT, Some(cancelled))
}

fn liteloader_checksum(
    manifest: &LiteLoaderManifest,
    game_version: &str,
    loader_version: &str,
) -> Option<String> {
    let data = manifest.versions.get(game_version)?;
    let find_md5 = |map: &Option<HashMap<String, serde_json::Value>>| -> Option<String> {
        let entries = map.as_ref()?;
        for obj in entries.values().filter_map(serde_json::Value::as_object) {
            for candidate in std::iter::once(obj).chain(obj.values().filter_map(serde_json::Value::as_object)) {
                if candidate.get("version").and_then(serde_json::Value::as_str) == Some(loader_version)
                    && let Some(md5) = candidate.get("md5").and_then(serde_json::Value::as_str)
                {
                    return Some(md5.to_owned());
                }
            }
        }
        None
    };
    find_md5(&data.artefacts).or_else(|| find_md5(&data.snapshots))
}

pub(super) fn build_liteloader_profile(
    game_version: &str,
    loader_version: &str,
    raw: &serde_json::Value,
    checksum: impl FnOnce() -> Option<String>,
) -> Result<LoaderProfile> {
    ensure!(
        raw["uid"].as_str() == Some("com.mumfrey.liteloader")
            && raw["version"].as_str() == Some(loader_version),
        "LiteLoader metadata profile does not match selected version"
    );
    let main_class = raw["mainClass"]
        .as_str()
        .filter(|s| !s.is_empty())
        .unwrap_or("net.minecraft.launchwrapper.Launch")
        .to_owned();
    let tweakers = raw["+tweakers"]
        .as_array()
        .context("LiteLoader metadata missing tweakers")?;
    let mut game_args = Vec::new();
    for item in tweakers {
        if let Some(tweaker) = item.as_str().filter(|s| !s.trim().is_empty()) {
            game_args.push(Argument::Simple("--tweakClass".into()));
            game_args.push(Argument::Simple(tweaker.trim().to_owned()));
        }
    }
    ensure!(!game_args.is_empty(), "LiteLoader metadata has no tweakers");

    let raw_libs = raw["libraries"]
        .as_array()
        .context("LiteLoader metadata has no libraries")?;
    let mut libraries = Vec::with_capacity(raw_libs.len());
    let mut checksum = Some(checksum);
    let mut liteloader_md5 = None;
    for entry in raw_libs {
        let name = entry["name"]
            .as_str()
            .context("LiteLoader library missing Maven name")?;
        let raw_url = entry["url"].as_str().unwrap_or_default().trim();
        let (url, md5) = if name.starts_with("com.mumfrey:liteloader:") {
            if let Some(find_checksum) = checksum.take() {
                liteloader_md5 = find_checksum();
            }
            let normalized = if raw_url.is_empty() {
                "https://dl.liteloader.com/versions/".to_owned()
            } else {
                raw_url.replacen("http://dl.liteloader.com/", "https://dl.liteloader.com/", 1)
            };
            (normalized, liteloader_md5.clone())
        } else if raw_url == "http://repo.liteloader.com/" || raw_url == "https://repo.liteloader.com/" {
            ("https://repo.maven.apache.org/maven2/".to_owned(), None)
        } else if raw_url.is_empty() {
            (crate::build_config::endpoints::minecraft_libraries_cdn(), None)
        } else {
            (
                raw_url.replacen("http://repo.maven.apache.org/", "https://repo.maven.apache.org/", 1),
                None,
            )
        };
        libraries.push(MavenLibrary {
            name: name.to_owned(),
            url,
            sha1: None,
            size: None,
            rules: None,
            md5,
        });
    }

    let profile = LoaderProfile {
        inherits_from: game_version.to_owned(),
        main_class,
        libraries,
        arguments: Arguments {
            jvm: Vec::new(),
            game: game_args,
        },
    };
    validate_loader_profile(&profile, game_version)?;
    Ok(profile)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_the_official_liteloader_metadata_origin() -> Result<()> {
        let index = reqwest::Url::parse(crate::meta::PRISM_META_BASE)?
            .join("com.mumfrey.liteloader/index.json")?;
        check_liteloader_meta_origin(&index)?;
        assert!(!super::super::assets_libs::trusted_download(&index));
        assert!(check_liteloader_meta_origin(&Url::parse("https://example.invalid/")?).is_err());
        Ok(())
    }
}
