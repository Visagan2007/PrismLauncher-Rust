use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::AtomicBool;

use anyhow::{Context, Result, ensure};
use reqwest::{Url, blocking::Client};
use serde::Deserialize;
use crate::meta::{MetaClient, MetaIndex, MetaRequirement};
use crate::system::{download_servers, http, http_cache::{self, CacheMode}};

use super::assets_libs::{
    check_cancelled, download_client, extend_url, fetch_json, has_verified_sha1, read_json_file, segment,
    verified_download,
};
use super::library_order;
use super::models::{
    Argument, Arguments, AssetIndexDownload, GameDownloads, JavaVersion, Library, LibraryDownloads,
    LiteLoaderManifest, LoaderProfile, LoaderVersionEntry, LoaderVersionInfo, LogConfiguration,
    Logging, MavenCoordinate, MavenLibrary, MinecraftLoader, PrismLaunchMetadata, Version, VersionDetails,
    VersionManifest,
};
use super::runtime_libraries::RuntimeKind;
use super::{MANIFEST_FRESHNESS, METADATA_LIMIT};

fn version_manifest_url() -> String {
    crate::build_config::endpoints::mojang_version_manifest()
}

pub fn versions() -> Result<Vec<Version>> {
    let mut versions = fetch_manifest(&download_client()?)?.versions;
    if let Ok(index) = MetaClient::default().fetch_index("net.minecraft") {
        merge_prism_catalog(&mut versions, index);
    }
    Ok(versions)
}

fn merge_prism_catalog(versions: &mut Vec<Version>, index: MetaIndex) {
    let mut known: HashSet<_> = versions.iter().map(|entry| entry.id.clone()).collect();
    versions.extend(index.versions.into_iter().filter_map(|entry| {
        if !matches!(entry.kind.as_str(), "experiment" | "old_snapshot")
            || entry.sha256.as_deref().is_none_or(str::is_empty)
            || !known.insert(entry.version.clone())
        {
            return None;
        }
        Some(Version {
            id: entry.version,
            kind: entry.kind,
            url: String::new(),
            sha1: String::new(),
            release_time: entry.release_time.unwrap_or_default(),
        })
    }));
    versions.sort_by(|left, right| right.release_time.cmp(&left.release_time));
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
    use crate::system::http_cache::{Family, CATALOG_MODE};
    http_cache::request(Family::General, client.get(super::assets_libs::parse_download_url(url)?), METADATA_LIMIT,
        CATALOG_MODE, None, http_cache::success, |bytes| {
            let xml = std::str::from_utf8(bytes)?;
            let document = roxmltree::Document::parse(xml)?;
            ensure!(document.root_element().tag_name().name() == "metadata", "Invalid Maven metadata document");
            Ok(parse_maven_metadata_versions(xml))
        })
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
            if !meta.kind.is_empty() {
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
    if http::download_servers().metadata.is_some() {
        return prism_loader_version_infos(loader_uid, minecraft_version);
    }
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
        Err(_) => prism_loader_version_infos(loader_uid, minecraft_version),
    }
}

fn prism_loader_version_infos(uid: &str, minecraft: &str) -> Result<Vec<LoaderVersionInfo>> {
    let entries = crate::meta::MetaClient::default().fetch_compatible_entries(uid, minecraft)?;
    Ok(entries.into_iter().map(|entry| LoaderVersionInfo {
        version: entry.version,
        release_time: entry.release_time.unwrap_or_default(),
        kind: entry.kind,
        recommended: entry.recommended,
    }).collect())
}

pub(super) fn fetch_manifest(client: &Client) -> Result<VersionManifest> {
    fetch_json(client, &version_manifest_url()).context("Parse Minecraft version catalog")
}

#[cfg(test)]
pub(super) fn version_details(
    client: &Client,
    root: &Path,
    id: &str,
    cancelled: &AtomicBool,
) -> Result<VersionDetails> {
    version_details_with_cache_policy(client, root, id, cancelled, false)
}

pub(super) fn version_details_with_cache_policy(
    client: &Client,
    root: &Path,
    id: &str,
    cancelled: &AtomicBool,
    cache_only: bool,
) -> Result<VersionDetails> {
    segment(id)?;
    check_cancelled(cancelled)?;
    let url = super::assets_libs::parse_download_url(&version_manifest_url())?;
    let official = || mojang_version_details(client, &url, root, id, cancelled, cache_only);
    let meta = if cache_only { MetaClient::cached_only(root) } else { MetaClient::with_cache(root, false) };
    let decode = |body: &[u8]| parse_prism_game_profile(body, id);
    let finish = |profile| finish_prism_game_profile(profile, |alias| {
        resolve_legacy_asset_index(client, root, id, alias, cancelled, cache_only)
    });
    let prism = || meta.fetch_catalog_component("net.minecraft", id, Some(cancelled), decode).and_then(finish);
    // An explicit Mojang server still controls the base profile for that catalog.
    if std::env::var_os("PRISM_MOJANG_MANIFEST_URL").is_some_and(|url| !url.is_empty()) {
        return match official() {
            Ok(details) => Ok(details),
            Err(error) => {
                check_cancelled(cancelled)?;
                prism().with_context(|| format!("Minecraft {id} from the configured catalog: {error:#}"))
            }
        };
    }
    let prism_error = match prism() {
        Ok(details) => return Ok(details),
        Err(error) => error,
    };
    check_cancelled(cancelled)?;
    match official() {
        Ok(details) => {
            if !cache_only {
                log::warn!(target: "launcher::launch", "Using Mojang metadata for {id}: {prism_error:#}");
            }
            Ok(details)
        }
        Err(official_error) => {
            check_cancelled(cancelled)?;
            if cache_only && meta.has_legacy_component_cache() {
                return meta.fetch_verified_component("net.minecraft", id, Some(cancelled), decode).and_then(finish)
                    .with_context(|| format!("Minecraft {id} is unavailable in the cached Prism and Mojang catalogs: {prism_error:#}; {official_error:#}"));
            }
            Err(official_error).with_context(|| format!("Read the verified Prism profile for Minecraft {id}: {prism_error:#}"))
        }
    }
}

pub(super) fn mojang_version_details(
    client: &Client, url: &Url, root: &Path, id: &str, cancelled: &AtomicBool, cache_only: bool,
) -> Result<VersionDetails> {
    let versions = launch_manifest(client, url, root, id, cancelled, cache_only)?;
    let entry = versions
        .versions
        .iter()
        .find(|version| version.id == id)
        .with_context(|| format!("Minecraft {id} is absent from the official catalog"))?;
    let path = root.join("versions").join(id).join(format!("{id}.json"));
    if cache_only {
        ensure!(
            has_verified_sha1(&path, &entry.sha1, None, METADATA_LIMIT, cancelled)?,
            "Cached Minecraft metadata is missing or invalid at {}", path.display()
        );
    } else {
        verified_download(client, &entry.url, &entry.sha1, None, METADATA_LIMIT, &path, cancelled)?;
    }
    let details: VersionDetails =
        read_json_file(&path, METADATA_LIMIT).context("Read Minecraft version metadata")?;
    ensure!(
        details.id == id,
        "Minecraft version metadata does not match the selected version"
    );
    Ok(details)
}

/// Resolve an old asset ID to a descriptor from Mojang metadata verified
/// against the official version manifest. A version name alone does not
/// guarantee that its asset index has the same ID.
pub(super) fn resolve_legacy_asset_index(
    client: &Client,
    root: &Path,
    game_version: &str,
    alias: &str,
    cancelled: &AtomicBool,
    cache_only: bool,
) -> Result<AssetIndexDownload> {
    segment(alias)?;
    if alias == "legacy" {
        return super::assets_libs::legacy_asset_descriptor(alias);
    }
    let url = super::assets_libs::parse_download_url(&version_manifest_url())?;
    let read = |version| mojang_version_details(client, &url, root, version, cancelled, cache_only);
    if let Ok(profile) = read(game_version)
        && profile.asset_index.id == alias
    {
        return Ok(profile.asset_index);
    }
    check_cancelled(cancelled)?;
    if alias != game_version {
        let profile = read(alias).with_context(|| format!("Resolve verified asset index {alias}"))?;
        ensure!(profile.asset_index.id == alias,
            "Minecraft {alias} provides asset index {} instead of {alias}", profile.asset_index.id);
        return Ok(profile.asset_index);
    }
    anyhow::bail!("No matching verified asset index for {alias}")
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PrismGameProfile {
    #[serde(flatten)]
    extras: serde_json::Map<String, serde_json::Value>,
    format_version: u32,
    uid: String,
    version: String,
    #[serde(rename = "type")]
    kind: String,
    main_class: Option<String>,
    applet_class: Option<String>,
    main_jar: PrismGameJar,
    asset_index: Option<AssetIndexDownload>,
    assets: Option<String>,
    #[serde(default)]
    libraries: Vec<Library>,
    #[serde(default)]
    requires: Vec<MetaRequirement>,
    compatible_java_name: Option<String>,
    #[serde(default)]
    compatible_java_majors: Vec<u32>,
    minecraft_arguments: Option<String>,
    logging: Option<LogConfiguration>,
    #[serde(default, rename = "+traits")]
    traits: Vec<String>,
    #[serde(default, rename = "+jvmArgs")]
    jvm_args: Vec<String>,
}

#[derive(Deserialize)]
struct PrismGameJar {
    downloads: LibraryDownloads,
}

#[cfg(test)]
pub(super) fn parse_prism_version(body: &[u8], expected_id: &str) -> Result<VersionDetails> {
    finish_prism_game_profile(parse_prism_game_profile(body, expected_id)?, super::assets_libs::legacy_asset_descriptor)
}

fn parse_prism_game_profile(body: &[u8], expected_id: &str) -> Result<PrismGameProfile> {
    use crate::instances::components::{component_main_jar, normalize_legacy_component};
    let mut raw: serde_json::Value = serde_json::from_slice(body).context("Read the Prism Minecraft profile")?;
    normalize_legacy_component(&mut raw);
    if raw.get("mainJar").is_none() && let Some(jar) = component_main_jar(&raw) {
        raw["mainJar"] = jar;
    }
    let profile: PrismGameProfile = serde_json::from_value(raw)
        .context("Read the Prism Minecraft profile")?;
    ensure!(profile.format_version == 1 && profile.uid == "net.minecraft" && profile.version == expected_id,
        "Unexpected Prism Minecraft metadata identity");
    Ok(profile)
}

fn finish_prism_game_profile(
    mut profile: PrismGameProfile,
    resolve_assets: impl FnOnce(&str) -> Result<AssetIndexDownload>,
) -> Result<VersionDetails> {
    let asset_index = match profile.asset_index.take() {
        Some(index) => index,
        None => resolve_assets(profile.assets.as_deref().context("Prism profile has no asset index")?)?,
    };
    let client = profile.main_jar.downloads.artifact.context("Prism Minecraft profile has no client download")?.file;
    let lwjgl = profile.requires.into_iter().find_map(|entry| {
        let kind = RuntimeKind::from_uid(&entry.uid).filter(|kind| kind.is_lwjgl())?;
        Some((kind, entry.equals.or(entry.suggests)?))
    });
    for library in &mut profile.libraries {
        library.fill_missing_download_paths()?;
    }
    let java_version = profile.compatible_java_majors.first().map(|major| JavaVersion {
        major_version: *major,
        component: profile.compatible_java_name,
    });
    let main_class = profile.main_class.or_else(|| {
        profile.traits.iter().any(|value| value == "legacyLaunch")
            .then(|| "net.minecraft.client.Minecraft".to_owned())
    }).context("Prism Minecraft profile has no main class")?;
    Ok(VersionDetails {
        id: profile.version,
        kind: profile.kind,
        main_class,
        java_version,
        asset_index,
        downloads: GameDownloads { client },
        libraries: profile.libraries,
        arguments: None,
        minecraft_arguments: profile.minecraft_arguments,
        logging: profile.logging.map(|client| Logging { client }),
        prism: PrismLaunchMetadata {
            resolved: true,
            extras: profile.extras,
            loader: None,
            lwjgl,
            applet_class: profile.applet_class,
            java_majors: profile.compatible_java_majors,
            jvm_args: profile.jvm_args,
            traits: profile.traits,
        },
    })
}

pub(super) fn launch_manifest(
    client: &Client,
    url: &Url,
    root: &Path,
    version: &str,
    cancelled: &AtomicBool,
    cache_only: bool,
) -> Result<VersionManifest> {
    let path = root.join("versions/version_manifest_v2.json");
    http_cache::get(
        client, url, &path, METADATA_LIMIT, manifest_cache_mode(cache_only),
        Some(cancelled),
        |body| {
            let manifest: VersionManifest = serde_json::from_slice(body)?;
            ensure!(
                manifest.versions.iter().any(|entry| entry.id == version),
                "Minecraft {version} is absent from the official catalog"
            );
            Ok(manifest)
        },
    )
}

fn manifest_cache_mode(cache_only: bool) -> CacheMode {
    if cache_only { CacheMode::Offline } else { CacheMode::Reuse(MANIFEST_FRESHNESS) }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PrismLoaderProfile {
    #[serde(flatten)]
    extras: serde_json::Map<String, serde_json::Value>,
    format_version: u32,
    uid: String,
    version: String,
    main_class: String,
    libraries: Vec<MavenLibrary>,
    #[serde(default)]
    requires: Vec<MetaRequirement>,
    #[serde(default, rename = "+jvmArgs")]
    jvm_args: Vec<String>,
    #[serde(default, rename = "+tweakers")]
    tweakers: Vec<String>,
}

pub(super) fn resolve_loader_profile(
    client: &Client, root: &Path, loader: MinecraftLoader, minecraft: &str,
    version: &str, cancelled: &AtomicBool, cache_only: bool,
) -> Result<LoaderProfile> {
    let meta = if cache_only { MetaClient::cached_only(root) } else { MetaClient::with_cache(root, false) };
    let parse = |body: &[u8]| parse_prism_loader(body, loader, minecraft, version);
    let profile = if cache_only && meta.has_legacy_component_cache() {
        meta.fetch_verified_component(loader.uid(), version, Some(cancelled), parse)
    } else {
        meta.fetch_catalog_component(loader.uid(), version, Some(cancelled), parse)
    };
    match profile {
        Ok(profile) => Ok(profile),
        Err(error) => {
            check_cancelled(cancelled)?;
            let fallback = read_loader_profile(client, root, loader, minecraft, version, cancelled, cache_only);
            if fallback.is_ok() && !cache_only {
                log::warn!(target: "launcher::launch", "Using {} provider metadata for {version}: {error:#}", loader.name());
            }
            fallback.with_context(|| format!("Read the verified Prism profile for {} {version}: {error:#}", loader.name()))
        }
    }
}

fn parse_prism_loader(body: &[u8], loader: MinecraftLoader, minecraft: &str, version: &str) -> Result<LoaderProfile> {
    let mut value: serde_json::Value = serde_json::from_slice(body).context("Parse Prism loader profile")?;
    crate::instances::components::normalize_legacy_component(&mut value);
    let raw: PrismLoaderProfile = serde_json::from_value(value).context("Parse Prism loader profile")?;
    ensure!(raw.format_version == 1 && raw.uid == loader.uid() && raw.version == version,
        "Unexpected Prism loader metadata identity");
    for requirement in raw.requires.iter().filter(|requirement| requirement.uid == "net.minecraft") {
        ensure!(requirement.exact().is_none_or(|required| required == minecraft),
            "Prism loader profile requires a different Minecraft version");
    }
    let mut extras = raw.extras;
    extras.insert("mainClass".into(), serde_json::json!(raw.main_class));
    extras.insert("+jvmArgs".into(), serde_json::json!(raw.jvm_args));
    extras.insert("+tweakers".into(), serde_json::json!(raw.tweakers));
    let mut profile = LoaderProfile {
        extras,
        inherits_from: minecraft.to_owned(),
        main_class: raw.main_class,
        libraries: raw.libraries,
        arguments: Arguments::default(),
    };
    for requirement in &raw.requires {
        if let Some(mapping) = RuntimeKind::from_uid(&requirement.uid).filter(|kind| !kind.is_lwjgl())
            && !profile.libraries.iter().any(|library| mapping.matches(&library.name))
        {
            let version = requirement.exact().or(requirement.suggestion()).unwrap_or(minecraft);
            profile.libraries.push(mapping.mapping(version)?);
        }
    }
    for library in &profile.libraries {
        MavenCoordinate::parse(&library.name)?;
    }
    validate_loader_profile(&profile, minecraft)?;
    Ok(profile)
}

pub(super) fn read_loader_profile(
    client: &Client,
    root: &Path,
    loader: MinecraftLoader,
    game_version: &str,
    loader_version: &str,
    cancelled: &AtomicBool,
    cache_only: bool,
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
    let url = super::assets_libs::parse_download_url(url.as_str())?;
    http_cache::get(
        client, &url, &path, METADATA_LIMIT, manifest_cache_mode(cache_only),
        Some(cancelled),
        |body| {
            let profile = serde_json::from_slice(body)
                .with_context(|| format!("Parse {} {loader_version} profile", loader.name()))?;
            validate_loader_profile(&profile, game_version)?;
            Ok(profile)
        },
    )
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
    cache_only: bool,
) -> Result<LoaderProfile> {
    check_cancelled(cancelled)?;
    let game_version = segment(game_version)?;
    let loader_version = segment(loader_version)?;
    let uid = MinecraftLoader::LiteLoader.uid();
    let meta_base = http::download_servers().metadata_base();

    let cache_path = download_servers::metadata_cache(&root.join("loader-profiles"), &meta_base)
        .join(uid)
        .join(game_version)
        .join(format!("{loader_version}.json"));

    let meta = if cache_only { MetaClient::cached_only(root) } else { MetaClient::with_cache(root, false) };
    let decode = |body: &[u8]| {
            let profile: serde_json::Value = serde_json::from_slice(body)?;
            ensure!(
                profile["formatVersion"].as_u64() == Some(1)
                    && profile["uid"].as_str() == Some(uid)
                    && profile["version"].as_str() == Some(loader_version),
                "LiteLoader metadata profile does not match selected version"
            );
            Ok(profile)
    };
    let cached_profile = if cache_only && meta.has_legacy_component_cache() {
        meta.fetch_verified_component(uid, loader_version, Some(cancelled), decode)
    } else {
        meta.fetch_catalog_component(uid, loader_version, Some(cancelled), decode)
    };
    let raw_profile = match cached_profile {
        Ok(value) => value,
        Err(error) if cache_only && error.chain().any(|cause| cause.downcast_ref::<std::io::Error>()
            .is_some_and(|error| error.kind() == std::io::ErrorKind::NotFound))
            || error.downcast_ref::<reqwest::Error>()
            .is_some_and(|error| error.is_connect() || error.is_timeout()) => {
            // Older versions stored an already validated LiteLoader profile
            // outside the shared component cache.
            read_json_file::<serde_json::Value>(&cache_path, METADATA_LIMIT).or(Err(error))?
        }
        Err(error) => return Err(error),
    };

    check_cancelled(cancelled)?;
    let profile = build_liteloader_profile(game_version, loader_version, &raw_profile, || {
        if cache_only {
            return None;
        }
        let url = super::assets_libs::parse_download_url(&crate::build_config::endpoints::liteloader_versions()).ok()?;
        let manifest = http_cache::request(crate::system::http_cache::Family::General, client.get(url), METADATA_LIMIT,
            crate::system::http_cache::CATALOG_MODE, Some(cancelled), http_cache::success,
            |bytes| serde_json::from_slice::<LiteLoaderManifest>(bytes).map_err(Into::into)).ok()?;
        liteloader_checksum(&manifest, game_version, loader_version)
    });
    check_cancelled(cancelled)?;
    profile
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
            absolute_url: entry["MMC-absoluteUrl"].as_str().map(str::to_owned),
            hint: entry["MMC-hint"].as_str().map(str::to_owned),
            sha1: None,
            size: None,
            rules: None,
            md5,
        });
    }

    let profile = LoaderProfile {
        extras: Default::default(),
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
    #[ignore = "reads official Prism Minecraft, Fabric, Quilt and LWJGL package metadata"]
    fn live_prism_catalog_supplies_shared_game_and_loader_profiles() -> Result<()> {
        let _providers = crate::build_config::EnvVarGuard::set_many(&[
            ("PRISM_MOJANG_MANIFEST_URL", None), ("PRISM_META_URL", None),
        ]);
        let root = tempfile::tempdir()?;
        let cancelled = AtomicBool::new(false);
        let client = download_client()?;
        for version in ["1.21.4", "1.5.2", "a1.2.6"] {
            let profile = version_details(&client, root.path(), version, &cancelled)?;
            assert!(profile.prism.lwjgl.is_some(), "Missing Prism runtime selection for {version}");
            assert!(!profile.prism.traits.is_empty(), "Missing Prism launch traits for {version}");
            assert!(profile.minecraft_arguments.is_some());
            let cached = version_details_with_cache_policy(&client, root.path(), version, &cancelled, true)?;
            assert_eq!(cached.main_class, profile.main_class);
            assert_eq!(cached.downloads.client.sha1, profile.downloads.client.sha1);
        }
        for (loader, version) in [(MinecraftLoader::Fabric, "0.16.14"), (MinecraftLoader::Quilt, "0.29.0-beta.2")] {
            let online = resolve_loader_profile(&client, root.path(), loader, "1.21.4", version, &cancelled, false)?;
            let cached = resolve_loader_profile(&client, root.path(), loader, "1.21.4", version, &cancelled, true)?;
            assert_eq!(online.main_class, cached.main_class);
            assert!(online.libraries.iter().any(|library| library.name == "net.fabricmc:intermediary:1.21.4"));
            assert!(!root.path().join("loader-profiles").join(loader.uid()).exists());
        }
        Ok(())
    }

    #[test]
    fn accepts_the_official_liteloader_metadata_origin() -> Result<()> {
        let base = Url::parse(download_servers::METADATA)?;
        let index = base.join("com.mumfrey.liteloader/index.json")?;
        assert!(download_servers::serves(&base, &index));
        assert!(!super::super::assets_libs::trusted_download(&index));
        assert!(!download_servers::serves(&base, &Url::parse("https://example.invalid/")?));
        Ok(())
    }
}
